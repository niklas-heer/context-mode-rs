//! `Tool(pattern)` rules: Claude Code, Qwen and ZCode.

use std::path::{Path, PathBuf};

use cm_core::Result;
use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use serde_json::Value;

use super::{Origin, json_files};
use crate::files::read_json;
use crate::paths::config_dir;

pub(super) fn claude_code(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let managed = if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    claude_code_with(Path::new(managed), env, worktree)
}

fn claude_code_with(managed: &Path, env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let user = config_dir(cm_core::AgentId::ClaudeCode, env);
    let mut files = vec![(managed.join("managed-settings.json"), managed)];
    let parts = json_files(&managed.join("managed-settings.d"))?;
    files.extend(parts.into_iter().map(|file| (file, managed)));
    files.push((user.join("settings.json"), user.as_path()));
    for name in [".claude/settings.json", ".claude/settings.local.json"] {
        files.push((worktree.join(name), worktree));
    }
    let mut rules = Vec::new();
    for (file, root) in files {
        let Some(settings) = read_json(&file)? else {
            continue;
        };
        for (key, effect) in [("deny", RuleEffect::Deny), ("ask", RuleEffect::Ask)] {
            for (tool, pattern) in entries(&settings, &["permissions", key]) {
                // `/path` starts at the directory of the settings, and other relative paths at the project.
                let anchored = pattern.is_some_and(|p| p.starts_with('/') && !p.starts_with("//"));
                let base = if anchored { root } else { worktree };
                let origin = Origin { file: &file, base };
                rules.extend(claude_rule(&origin, effect, tool, pattern));
            }
        }
    }
    Ok(rules)
}

fn claude_rule(
    origin: &Origin<'_>,
    effect: RuleEffect,
    name: &str,
    pattern: Option<&str>,
) -> Option<UserRule> {
    let pattern = pattern.filter(|p| *p != "*");
    let tool = match (name, pattern) {
        ("Bash" | "PowerShell", _) => RuleTool::Shell,
        ("Read", _) => RuleTool::Read,
        ("Edit", _) => RuleTool::Edit,
        ("WebFetch", _) => RuleTool::Fetch,
        (_, None) => RuleTool::Named(whole_server(name)),
        // Claude Code itself does not apply a pattern to other tools, except to their parameters.
        (_, Some(_)) => return None,
    };
    Some(origin.rule(effect, tool, pattern.map(str::to_owned)))
}

/// `mcp__github` covers every tool of that server.
fn whole_server(name: &str) -> String {
    let server_only = name
        .strip_prefix("mcp__")
        .is_some_and(|rest| !rest.contains("__") && !rest.contains('*'));
    if server_only {
        format!("{name}__*")
    } else {
        name.to_owned()
    }
}

/// `Tool` and `Tool(pattern)` strings in the list at `path`.
fn entries<'a>(settings: &'a Value, path: &[&str]) -> Vec<(&'a str, Option<&'a str>)> {
    let list = path.iter().try_fold(settings, |v, key| v.get(*key));
    let strings = list
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    strings.map(split).collect()
}

pub(super) fn split(entry: &str) -> (&str, Option<&str>) {
    let entry = entry.trim();
    match entry.strip_suffix(')').and_then(|e| e.split_once('(')) {
        Some((tool, pattern)) => (tool.trim(), Some(pattern.trim())),
        None => (entry, None),
    }
}

pub(super) fn qwen(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let system = env
        .var("QWEN_CODE_SYSTEM_SETTINGS_PATH")
        .unwrap_or("/etc/qwen-code/settings.json");
    let files = [
        PathBuf::from(system),
        env.home.join(".qwen/settings.json"),
        worktree.join(".qwen/settings.json"),
    ];
    let lists: [(&[&str], RuleEffect); 3] = [
        (&["permissions", "deny"], RuleEffect::Deny),
        (&["permissions", "ask"], RuleEffect::Ask),
        (&["tools", "exclude"], RuleEffect::Deny),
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
        for (path, effect) in lists {
            for (tool, pattern) in entries(&settings, path) {
                qwen_rule(&origin, effect, tool, pattern, &mut rules);
            }
        }
    }
    Ok(rules)
}

fn qwen_rule(
    origin: &Origin<'_>,
    effect: RuleEffect,
    name: &str,
    pattern: Option<&str>,
    rules: &mut Vec<UserRule>,
) {
    let mut add = |tool: RuleTool, pattern: Option<String>| rules.push(origin.rule(effect, tool, pattern));
    let same = pattern.map(str::to_owned);
    match name {
        "Bash" | "Shell" | "run_shell_command" | "ShellTool" => add(RuleTool::Shell, same),
        "Read" | "ReadFile" | "read_file" => add(RuleTool::Read, same),
        // `Edit` is a group of tools. The others name one tool, and only a pattern-free rule can say that.
        "Edit" => add(RuleTool::Edit, same),
        "EditFile" | "edit" | "Write" | "WriteFile" | "write_file" | "NotebookEdit" | "notebook_edit" => {
            if pattern.is_some() {
                add(RuleTool::Edit, same);
            } else {
                let tool = match name {
                    "EditFile" | "edit" => "edit",
                    "NotebookEdit" | "notebook_edit" => "notebook_edit",
                    _ => "write_file",
                };
                add(RuleTool::Named(tool.to_owned()), None);
            }
        }
        "WebFetch" | "web_fetch" => match pattern.filter(|p| *p != "*") {
            None => add(RuleTool::Fetch, None),
            // A host covers its subdomains.
            Some(host) => {
                let host = host.trim_start_matches("domain:").trim_start_matches("*.");
                add(RuleTool::Fetch, Some(format!("domain:{host}")));
                add(RuleTool::Fetch, Some(format!("domain:*.{host}")));
            }
        },
        "Grep" | "SearchFiles" | "grep_search" | "Glob" | "FindFiles" | "glob" => add(RuleTool::Search, same),
        _ if pattern.is_none() => add(RuleTool::Named(whole_server(name)), None),
        _ => {}
    }
}

pub(super) fn zcode(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let files = [
        env.home.join(".zcode/cli/config.json"),
        worktree.join("zcode.json"),
        worktree.join(".zcode/config.json"),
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
        let denied = entries(&settings, &["permission", "disallowedTools"]).into_iter();
        rules.extend(denied.filter_map(|(tool, p)| claude_rule(&origin, RuleEffect::Deny, tool, p)));
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The managed directory is a fixed system path, so this cannot run through the public entry point.
    #[test]
    fn managed_settings_and_their_parts_are_read() {
        let t = tempfile::tempdir().unwrap();
        let managed = t.path().join("etc");
        std::fs::create_dir_all(managed.join("managed-settings.d")).unwrap();
        let write = |name: &str, text: &str| std::fs::write(managed.join(name), text).unwrap();
        write(
            "managed-settings.json",
            r#"{"permissions": {"deny": ["Bash(nc *)"]}}"#,
        );
        write(
            "managed-settings.d/10-web.json",
            r#"{"permissions": {"ask": ["WebFetch"]}}"#,
        );
        let env = Env {
            home: t.path().to_path_buf(),
            ..Env::default()
        };
        let rules = claude_code_with(&managed, &env, &t.path().join("app")).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].pattern.as_deref(), Some("nc *"));
        assert_eq!(rules[1].tool, RuleTool::Fetch);
    }
}
