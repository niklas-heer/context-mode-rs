//! What a host tool call is about.

use cm_core::AgentId;
use cm_core::agent::AgentProfile;
use cm_core::consts::{NAME, TOOLS};
use cm_core::event::ToolKind;
use serde_json::{Map, Value};

use crate::table::CLAUDE_CODE;

pub(crate) fn classify(agent: &AgentProfile, name: &str, input: &Value) -> ToolKind {
    if let Some(tool) = own_tool(agent, name) {
        return ToolKind::Own {
            tool: tool.to_owned(),
        };
    }
    if let Some(kind) = built_in(agent, name, input) {
        return kind;
    }
    // Copilot CLI uses the tool names of Claude Code when its hook names are in PascalCase.
    if agent.id == AgentId::CopilotCli
        && let Some(kind) = built_in(&CLAUDE_CODE, name, input)
    {
        return kind;
    }
    match foreign(agent, name) {
        Some((server, tool)) => ToolKind::ForeignMcp {
            server: server.to_owned(),
            tool: tool.to_owned(),
        },
        None => ToolKind::Other,
    }
}

/// One of our tools, under any server or plugin name that contains ours. The original `context-mode` has tools with
/// the same names, so the server name must match.
fn own_tool(agent: &AgentProfile, name: &str) -> Option<&'static str> {
    let tool = TOOLS.into_iter().find(|t| name.ends_with(t))?;
    let prefix = name.strip_suffix(tool)?;
    let ours = if prefix.is_empty() {
        agent.in_process
    } else {
        names_us(prefix) && prefix.ends_with(['_', '-', '/'])
    };
    ours.then_some(tool)
}

/// Whether a server or plugin name is ours. Some agents turn hyphens into underscores.
pub(crate) fn names_us(name: &str) -> bool {
    name.replace('_', "-").contains(NAME)
}

fn foreign<'a>(agent: &AgentProfile, name: &'a str) -> Option<(&'a str, &'a str)> {
    if let Some(rest) = name.strip_prefix("mcp__") {
        return rest.split_once("__");
    }
    if let Some(rest) = name.strip_prefix('@') {
        return rest.split_once('/');
    }
    if let Some(rest) = name.strip_prefix("mcp_") {
        return rest.split_once('_');
    }
    // Copilot CLI joins server and tool with a hyphen. None of its own tools has one.
    (agent.id == AgentId::CopilotCli).then(|| name.rsplit_once('-'))?
}

fn built_in(agent: &AgentProfile, name: &str, input: &Value) -> Option<ToolKind> {
    let empty = Map::new();
    let fields = input.as_object().unwrap_or(&empty);
    let kind = if agent.shell_tools.contains(&name) {
        ToolKind::Shell {
            command: command(fields),
            description: text(fields, &["description", "explanation"]).map(str::to_owned),
        }
    } else if agent.read_tools.contains(&name) {
        read(fields)?
    } else if agent.search_tools.contains(&name) {
        ToolKind::Search {
            pattern: text(fields, &["pattern", "query", "regex"])
                .unwrap_or_default()
                .to_owned(),
            path: text(fields, &["path", "dir_path"]).map(str::to_owned),
        }
    } else if agent.fetch_tools.contains(&name) {
        ToolKind::Fetch { url: url(fields) }
    } else if agent.edit_tools.contains(&name) {
        ToolKind::Edit {
            paths: edited_paths(input),
        }
    } else if agent.question_tools.contains(&name) {
        ToolKind::Question
    } else {
        return None;
    };
    Some(kind)
}

const PATH_KEYS: [&str; 5] = ["file_path", "filePath", "path", "notebook_path", "absolute_path"];
const RANGE_KEYS: [&str; 8] = [
    "offset",
    "limit",
    "pages",
    "start_line",
    "end_line",
    "startLine",
    "endLine",
    "view_range",
];

fn text<'a>(fields: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| fields.get(*k)?.as_str())
}

fn command(fields: &Map<String, Value>) -> String {
    match fields.get("command") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(words)) => {
            let words = words
                .iter()
                .filter_map(Value::as_str)
                .map(cm_core::text::shell_quote);
            words.collect::<Vec<_>>().join(" ")
        }
        _ => String::new(),
    }
}

/// `None` when the call reads several files, because then no single size or range describes it.
fn read(fields: &Map<String, Value>) -> Option<ToolKind> {
    let bounded = |f: &Map<String, Value>| RANGE_KEYS.iter().any(|k| f.get(*k).is_some_and(|v| !v.is_null()));
    if let Some(path) = text(fields, &PATH_KEYS) {
        return Some(ToolKind::Read {
            path: path.to_owned(),
            bounded: bounded(fields),
        });
    }
    // Kiro 2 sends a list of operations, Gemini a list of patterns.
    let one = |key: &str| match fields.get(key)?.as_array()?.as_slice() {
        [only] => Some(only),
        _ => None,
    };
    if let Some(path) = one("include").or_else(|| one("paths")).and_then(Value::as_str) {
        return Some(ToolKind::Read {
            path: path.to_owned(),
            bounded: false,
        });
    }
    let operation = one("operations")?.as_object()?;
    Some(ToolKind::Read {
        path: text(operation, &PATH_KEYS)?.to_owned(),
        bounded: bounded(operation),
    })
}

/// Gemini has no `url` field. Its prompt contains the address.
fn url(fields: &Map<String, Value>) -> String {
    let first = || fields.get("urls")?.as_array()?.first()?.as_str();
    let in_prompt = || {
        let words = fields.get("prompt")?.as_str()?.split_whitespace();
        words
            .map(|w| w.trim_matches(|c: char| "<>()[]\"'`,;".contains(c)))
            .find(|w| {
                let scheme = w.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
                matches!(scheme.as_deref(), Some("http" | "https"))
            })
    };
    text(fields, &["url"])
        .or_else(first)
        .or_else(in_prompt)
        .unwrap_or_default()
        .to_owned()
}

fn edited_paths(input: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    match input {
        Value::String(patch) => patched_paths(patch, &mut paths),
        Value::Object(fields) => {
            paths.extend(text(fields, &PATH_KEYS).map(str::to_owned));
            for key in ["command", "patchText", "patch", "input"] {
                if let Some(patch) = text(fields, &[key]) {
                    patched_paths(patch, &mut paths);
                }
            }
            let parts = ["replacements", "edits", "files"].into_iter();
            for part in parts.filter_map(|k| fields.get(k)?.as_array()).flatten() {
                let path = part.as_object().and_then(|f| text(f, &PATH_KEYS));
                paths.extend(path.map(str::to_owned));
            }
        }
        _ => {}
    }
    let mut seen = std::collections::BTreeSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    paths
}

/// Paths named by the file headers of the `apply_patch` format.
fn patched_paths(patch: &str, paths: &mut Vec<String>) {
    const HEADERS: [&str; 4] = [
        "*** Add File: ",
        "*** Update File: ",
        "*** Delete File: ",
        "*** Move to: ",
    ];
    let named = patch
        .lines()
        .filter_map(|line| HEADERS.iter().find_map(|h| line.strip_prefix(h)));
    paths.extend(named.map(|p| p.trim().to_owned()));
}
