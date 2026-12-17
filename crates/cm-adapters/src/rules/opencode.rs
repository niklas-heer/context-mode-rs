//! OpenCode: the `permission` object. The last pattern that matches wins.

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use cm_core::{AgentId, Result};
use serde_json::{Map, Value};

use super::Origin;
use crate::files::read_json;
use crate::paths::config_dir;

const TOOLS: [(&str, RuleTool); 4] = [
    ("bash", RuleTool::Shell),
    ("read", RuleTool::Read),
    ("edit", RuleTool::Edit),
    ("webfetch", RuleTool::Fetch),
];

/// One pattern with its action and the file that set it.
struct Step {
    pattern: String,
    action: String,
    file: PathBuf,
}

pub(super) fn rules(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let user = config_dir(AgentId::OpenCode, env);
    let mut own = Vec::new();
    for name in ["config.json", "opencode.json", "opencode.jsonc"] {
        own.push(user.join(name));
    }
    own.extend(env.var("OPENCODE_CONFIG").map(PathBuf::from));
    let places = [worktree.to_path_buf(), worktree.join(".opencode")];
    let project = places
        .iter()
        .flat_map(|dir| ["opencode.json", "opencode.jsonc"].map(|name| dir.join(name)));
    // For OpenCode, the project wins. For us, a repository can add rules and cannot lift one of the user's.
    let mut rules = rules_of(own, worktree)?;
    rules.extend(rules_of(project, worktree)?);
    Ok(rules)
}

/// The rules of files that override each other.
fn rules_of(files: impl IntoIterator<Item = PathBuf>, worktree: &Path) -> Result<Vec<UserRule>> {
    // Later files add to earlier ones and win for the same pattern.
    let mut lists: [Vec<Step>; TOOLS.len()] = Default::default();
    let mut named = Vec::new();
    for file in files {
        let Some(settings) = read_json(&file)? else {
            continue;
        };
        let permissions = permissions(&settings);
        for ((tool, _), list) in TOOLS.iter().zip(&mut lists) {
            for (name, value) in &permissions {
                if name == "*" || name == tool {
                    add_steps(list, value, &file);
                }
            }
        }
        let known = |name: &str| name == "*" || TOOLS.iter().any(|(tool, _)| *tool == name);
        for (name, value) in permissions.iter().filter(|(name, _)| !known(name)) {
            if let Some(effect) = value.as_str().and_then(effect) {
                let origin = Origin {
                    file: &file,
                    base: worktree,
                };
                named.push(origin.rule(effect, RuleTool::Named(name.clone()), None));
            }
        }
    }
    let mut rules = named;
    for ((_, tool), list) in TOOLS.iter().zip(&lists) {
        for (at, step) in list.iter().enumerate() {
            let later = list.get(at + 1..).unwrap_or_default();
            rules.extend(step.rule(later, tool, worktree));
        }
    }
    Ok(rules)
}

/// `permission` as an object. A string sets every tool. `tools: {bash: false}` is the older way to deny one.
fn permissions(settings: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let off = settings.get("tools").and_then(Value::as_object);
    for (name, value) in off.into_iter().flatten() {
        if value == &Value::Bool(false) {
            out.insert(name.clone(), "deny".into());
        }
    }
    match settings.get("permission") {
        Some(Value::Object(fields)) => out.extend(fields.clone()),
        Some(all @ Value::String(_)) => {
            out.insert("*".to_owned(), all.clone());
        }
        _ => {}
    }
    out
}

fn add_steps(list: &mut Vec<Step>, value: &Value, file: &Path) {
    let mut add = |pattern: &str, action: &Value| {
        let Some(action) = action.as_str() else {
            return;
        };
        list.retain(|s| s.pattern != pattern);
        list.push(Step {
            pattern: pattern.to_owned(),
            action: action.to_owned(),
            file: file.to_path_buf(),
        });
    };
    match value {
        Value::Object(patterns) => patterns.iter().for_each(|(p, action)| add(p, action)),
        action => add("*", action),
    }
}

fn effect(action: &str) -> Option<RuleEffect> {
    match action {
        "deny" => Some(RuleEffect::Deny),
        "ask" => Some(RuleEffect::Ask),
        _ => None,
    }
}

impl Step {
    fn rule(&self, later: &[Self], tool: &RuleTool, worktree: &Path) -> Option<UserRule> {
        let mut effect = effect(&self.action)?;
        if later.iter().any(|s| s.pattern == "*") {
            return None;
        }
        // A later pattern that can match the same call makes an exception, which `UserRule` cannot hold.
        let excepted = later
            .iter()
            .any(|s| s.action != self.action && overlap(&s.pattern, &self.pattern));
        if excepted || self.pattern.contains('?') {
            effect = RuleEffect::Ask;
        }
        let pattern = self.pattern.replace('?', "*").replace("$HOME/", "~/");
        let pattern = match tool {
            RuleTool::Read | RuleTool::Edit if pattern.starts_with('/') => Some(format!("/{pattern}")),
            RuleTool::Fetch => {
                let address = pattern
                    .split_once("://")
                    .map_or(pattern.as_str(), |(_, rest)| rest);
                let (host, path) = address.split_once('/').unwrap_or((address, "*"));
                if path != "*" && path != "**" {
                    effect = RuleEffect::Ask;
                }
                (host != "*").then(|| format!("domain:{}", host.trim_end_matches('*')))
            }
            _ => Some(pattern),
        };
        let origin = Origin {
            file: &self.file,
            base: worktree,
        };
        Some(origin.rule(effect, tool.clone(), pattern))
    }
}

/// Whether two wildcard patterns can match the same text, judged by the text before their first wildcard.
fn overlap(a: &str, b: &str) -> bool {
    let fixed = |p: &str| {
        p.split(['*', '?'])
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_owned()
    };
    let (a, b) = (fixed(a), fixed(b));
    a.starts_with(&b) || b.starts_with(&a)
}
