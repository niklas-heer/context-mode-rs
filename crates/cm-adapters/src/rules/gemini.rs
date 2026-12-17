//! Gemini CLI: policy files in TOML, and the older tool lists in `settings.json`.

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use cm_core::{AgentId, Result};
use serde_json::Value;

use super::claude::split;
use super::{Origin, widened};
use crate::files::{broken, list, read, read_json};
use crate::table::profile;

pub(super) fn rules(env: &Env, worktree: &Path, system: &Path) -> Result<Vec<UserRule>> {
    let user = env.home.join(".gemini");
    let mut rules = settings(env, worktree, system, &user)?;

    let mut policies = Vec::new();
    for (tier, dir) in [(1, &user), (2, &system.to_path_buf())] {
        for file in list(&dir.join("policies"), "toml")? {
            let text = read(&file)?.unwrap_or_default();
            let parsed: Value = toml::from_str(&text).map_err(|e| broken(&file, e.message()))?;
            let found = parsed
                .get("rule")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            policies.extend(
                found
                    .into_iter()
                    .map(|rule| Policy::new(tier, file.clone(), rule)),
            );
        }
    }
    for policy in &policies {
        let effect = match policy.text("decision") {
            Some("deny") => RuleEffect::Deny,
            Some("ask_user") => RuleEffect::Ask,
            _ => continue,
        };
        // An allow rule that ranks higher makes an exception, which `UserRule` cannot hold.
        let excepted = policies.iter().any(|other| {
            other.text("decision") == Some("allow") && other.rank > policy.rank && other.overlaps(policy)
        });
        let origin = Origin {
            file: &policy.file,
            base: worktree,
        };
        policy.add_to(&origin, effect, excepted, &mut rules);
    }
    Ok(rules)
}

fn settings(env: &Env, worktree: &Path, system: &Path, user: &Path) -> Result<Vec<UserRule>> {
    let system = env
        .var("GEMINI_CLI_SYSTEM_SETTINGS_PATH")
        .map_or_else(|| system.join("settings.json"), PathBuf::from);
    let files = [
        system,
        user.join("settings.json"),
        worktree.join(".gemini/settings.json"),
    ];
    let mut rules = Vec::new();
    for file in files {
        let Some(settings) = read_json(&file)? else {
            continue;
        };
        let origin = Origin {
            file: &file,
            base: worktree,
        };
        let tools = settings.get("tools");
        let lists = [
            (tools.and_then(|t| t.get("exclude")), RuleEffect::Deny),
            (settings.get("excludeTools"), RuleEffect::Deny),
            (tools.and_then(|t| t.get("confirmationRequired")), RuleEffect::Ask),
        ];
        for (list, effect) in lists {
            for entry in strings(list) {
                let (name, prefix) = split(entry);
                let prefix = prefix.map(|p| format!("{p} *"));
                rules.push(origin.rule(effect, canonical(name), prefix));
            }
        }
    }
    Ok(rules)
}

fn canonical(name: &str) -> RuleTool {
    let gemini = profile(AgentId::Gemini);
    if name == "ShellTool" || gemini.shell_tools.contains(&name) {
        RuleTool::Shell
    } else if name == "read_file" {
        RuleTool::Read
    } else if gemini.fetch_tools.contains(&name) {
        RuleTool::Fetch
    } else {
        RuleTool::Named(name.to_owned())
    }
}

/// A string or a list of strings.
fn strings(value: Option<&Value>) -> Vec<&str> {
    match value {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

struct Policy {
    /// Tier and priority. A higher rank wins.
    rank: (u8, i64),
    file: PathBuf,
    rule: Value,
}

impl Policy {
    fn new(tier: u8, file: PathBuf, rule: Value) -> Self {
        let priority = rule.get("priority").and_then(Value::as_i64).unwrap_or(0);
        Self {
            rank: (tier, priority),
            file,
            rule,
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.rule.get(key)?.as_str()
    }

    fn tools(&self) -> Vec<RuleTool> {
        let names = strings(self.rule.get("toolName"));
        if let Some(server) = self.text("mcpName") {
            let names = if names.is_empty() { vec!["*"] } else { names };
            let full = names.iter().map(|tool| format!("mcp_{server}_{tool}"));
            return full.map(RuleTool::Named).collect();
        }
        if !names.is_empty() {
            return names.into_iter().map(canonical).collect();
        }
        let shell = self
            .rule
            .get("commandPrefix")
            .or_else(|| self.rule.get("commandRegex"));
        vec![shell.map_or_else(|| RuleTool::Named("*".to_owned()), |_| RuleTool::Shell)]
    }

    fn overlaps(&self, other: &Self) -> bool {
        let everything = RuleTool::Named("*".to_owned());
        let (mine, theirs) = (self.tools(), other.tools());
        mine.contains(&everything) || theirs.contains(&everything) || mine.iter().any(|t| theirs.contains(t))
    }

    fn add_to(&self, origin: &Origin<'_>, effect: RuleEffect, excepted: bool, rules: &mut Vec<UserRule>) {
        // The rule holds only sometimes, or depends on more than the command.
        let conditional = [
            "modes",
            "subagent",
            "interactive",
            "toolAnnotations",
            "argsPattern",
            "commandRegex",
        ]
        .iter()
        .any(|key| self.rule.get(*key).is_some());
        let effect = if conditional || excepted {
            RuleEffect::Ask
        } else {
            effect
        };
        for tool in self.tools() {
            if tool != RuleTool::Shell {
                rules.push(origin.rule(effect, tool, None));
                continue;
            }
            let prefixes = strings(self.rule.get("commandPrefix"));
            if prefixes.is_empty() {
                let in_arguments = || {
                    self.text("argsPattern")?
                        .split_once(r#""command":""#)
                        .map(|(_, rest)| rest)
                };
                let regex = self.text("commandRegex").or_else(in_arguments);
                rules.push(origin.rule(effect, RuleTool::Shell, regex.and_then(widened)));
            }
            for prefix in prefixes {
                rules.push(origin.rule(effect, RuleTool::Shell, Some(format!("{prefix} *"))));
            }
        }
    }
}
