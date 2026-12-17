//! VS Code: terminal commands that always need a confirmation.

use std::path::Path;

use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use cm_core::{AgentId, Result};
use serde_json::Value;

use super::{Origin, widened};
use crate::files::{broken, read_json};
use crate::paths::config_dir;

pub(super) fn rules(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let files = [
        config_dir(AgentId::VsCode, env).join("settings.json"),
        worktree.join(".vscode/settings.json"),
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
        let entries = settings
            .get("chat.tools.terminal.autoApprove")
            .and_then(Value::as_object);
        for (command, value) in entries.into_iter().flatten() {
            if value.get("approve").unwrap_or(value) != &Value::Bool(false) {
                continue;
            }
            // VS Code can ask, so a rule that covers everything would ask for every command of the user.
            let pattern = match command.strip_prefix('/').and_then(|c| c.rsplit_once('/')) {
                Some((regex, _flags)) => widened(regex)
                    .ok_or_else(|| broken(&file, format!("`{command}` has no plain text at its start")))?,
                None => format!("{command} *"),
            };
            rules.push(origin.rule(RuleEffect::Ask, RuleTool::Shell, Some(pattern)));
        }
    }
    Ok(rules)
}
