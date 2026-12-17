//! What `setup` left behind, found the way an agent would: in the configuration files of the home.
//!
//! File names differ per agent and are the business of `cm-setup`, so this module looks at all files and finds our
//! entries by the path of our binary.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::binary;
use crate::world::files_below;

#[derive(Debug, Clone)]
pub struct HookEntry {
    pub file: PathBuf,
    /// The agent's event name.
    pub event: String,
    pub matcher: Option<String>,
    /// For `sh -c`.
    pub command: String,
    /// As written, in the agent's unit.
    pub timeout: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ServerEntry {
    pub file: PathBuf,
    /// Key of the entry, when the format has one.
    pub name: String,
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Installed {
    pub hooks: Vec<HookEntry>,
    pub servers: Vec<ServerEntry>,
    /// JavaScript that starts our bridge.
    pub shims: Vec<PathBuf>,
}

pub fn scan(home: &Path) -> Installed {
    let mut found = Installed::default();
    let ours = binary::path().to_str().unwrap();
    for file in files_below(home) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if !text.contains(ours) {
            continue;
        }
        match file.extension().and_then(|e| e.to_str()) {
            Some("js" | "mjs" | "cjs" | "ts" | "mts") if text.contains("bridge") => found.shims.push(file),
            Some("toml") => found.servers.extend(toml_server(&file, &text, ours)),
            Some("json" | "jsonc" | "json5") => {
                if let Some(value) = parse_jsonc(&text) {
                    walk(&file, &value, &mut Vec::new(), ours, &mut found);
                }
            }
            _ => {}
        }
    }
    found
}

/// JSON with comments and trailing commas.
pub fn parse_jsonc(text: &str) -> Option<Value> {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = rest.next() {
        match c {
            '\\' if in_string => {
                plain.push(c);
                plain.extend(rest.next());
            }
            '"' => {
                in_string = !in_string;
                plain.push(c);
            }
            '/' if !in_string && rest.peek() == Some(&'/') => while rest.next_if(|c| *c != '\n').is_some() {},
            '/' if !in_string && rest.peek() == Some(&'*') => {
                rest.next();
                let mut before = ' ';
                for c in rest.by_ref() {
                    if before == '*' && c == '/' {
                        break;
                    }
                    before = c;
                }
            }
            ']' | '}' if !in_string => {
                if plain.trim_end().ends_with(',') {
                    plain.truncate(plain.trim_end().len() - 1);
                }
                plain.push(c);
            }
            c => plain.push(c),
        }
    }
    serde_json::from_str(&plain).ok()
}

/// An entry is an object whose own `command` (and `args`) name our binary.
fn walk(file: &Path, value: &Value, path: &mut Vec<(String, Value)>, ours: &str, found: &mut Installed) {
    match value {
        Value::Array(items) => items.iter().for_each(|v| walk(file, v, path, ours, found)),
        Value::Object(map) => {
            let words = command_of(value);
            if words.iter().any(|w| w.contains(ours)) {
                let is = |word: &str| words.iter().any(|w| w.split_whitespace().any(|p| p == word));
                if is("mcp") {
                    found.servers.push(ServerEntry {
                        file: file.to_path_buf(),
                        name: path.last().map(|(k, _)| k.clone()).unwrap_or_default(),
                        command: words,
                    });
                } else if is("hook") {
                    found.hooks.push(hook_entry(file, value, path, &words));
                }
                return;
            }
            for (key, inner) in map {
                path.push((key.clone(), value.clone()));
                walk(file, inner, path, ours, found);
                path.pop();
            }
        }
        _ => {}
    }
}

fn command_of(entry: &Value) -> Vec<String> {
    let strings = |v: &Value| match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    };
    let mut words = strings(&entry["command"]);
    if words.is_empty() {
        words = strings(&entry["bash"]);
    }
    words.extend(strings(&entry["args"]));
    words
}

fn hook_entry(file: &Path, entry: &Value, path: &[(String, Value)], words: &[String]) -> HookEntry {
    let up = |key: &str| {
        let own = entry[key].as_str().map(str::to_owned);
        own.or_else(|| {
            path.iter()
                .rev()
                .find_map(|(_, parent)| parent[key].as_str().map(str::to_owned))
        })
    };
    // Grouped by event (`"PreToolUse": [{matcher, hooks: […]}]`) or with a `trigger` in each entry (Kiro).
    let event = up("trigger").or_else(|| {
        let structural = ["hooks", "events", "action"];
        path.iter()
            .rev()
            .map(|(k, _)| k.clone())
            .find(|k| !structural.contains(&k.as_str()))
    });
    let matcher = up("matcher");
    let timeout = ["timeout", "timeoutSec", "timeoutMs"].iter().find_map(|k| {
        entry[*k]
            .as_f64()
            .or_else(|| path.iter().rev().find_map(|(_, parent)| parent[*k].as_f64()))
    });
    let command = if words.len() == 1 {
        words[0].clone()
    } else {
        words
            .iter()
            .map(|w| format!("'{w}'"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    HookEntry {
        file: file.to_path_buf(),
        event: event.unwrap_or_default(),
        matcher,
        command,
        timeout,
    }
}

/// `[mcp_servers.<name>]` with `command` and `args` on one line each, as Codex has it.
fn toml_server(file: &Path, text: &str, ours: &str) -> Option<ServerEntry> {
    let mut name = String::new();
    let mut command: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(section) = line
            .strip_prefix("[mcp_servers.")
            .and_then(|l| l.strip_suffix(']'))
        {
            if !command.is_empty() {
                break;
            }
            section.trim_matches('"').clone_into(&mut name);
        } else if let Some((key, value)) = line.split_once('=') {
            let value: Value = serde_json::from_str(&value.trim().replace('\'', "\"")).unwrap_or_default();
            match key.trim() {
                "command" if value.as_str() == Some(ours) => command.push(ours.to_owned()),
                "args" if !command.is_empty() => {
                    command.extend(
                        value
                            .as_array()?
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned)),
                    );
                }
                _ => {}
            }
        }
    }
    (!command.is_empty()).then(|| ServerEntry {
        file: file.to_path_buf(),
        name,
        command,
    })
}
