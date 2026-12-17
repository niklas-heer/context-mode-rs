//! Deny and ask rules from the agent's own settings (EX-11, HK-3).
//!
//! Every reader gives patterns in the notation of Claude Code. A rule that this notation cannot express becomes an
//! ask rule with a wider pattern: our own runs refuse on it, and the agent enforces its exact rule for its own
//! tools. See `docs/adapters.md`.

mod claude;
mod codex;
mod gemini;
mod kiro;
mod opencode;
mod vscode;

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use cm_core::{AgentId, Result};

pub(crate) fn user_rules(agent: AgentId, env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    match agent {
        AgentId::ClaudeCode => claude::claude_code(env, worktree),
        AgentId::Qwen => claude::qwen(env, worktree),
        AgentId::ZCode => claude::zcode(env, worktree),
        AgentId::Codex => codex::rules(env, worktree),
        AgentId::Gemini => gemini::rules(env, worktree, Path::new("/etc/gemini-cli")),
        AgentId::VsCode => vscode::rules(env, worktree),
        AgentId::Kiro => kiro::rules(env, worktree),
        AgentId::OpenCode => opencode::rules(env, worktree),
        // These agents have no file with deny or ask rules.
        AgentId::CopilotCli | AgentId::Pi | AgentId::Omp => Ok(Vec::new()),
    }
}

/// Where rules come from and what their relative paths mean.
#[derive(Clone, Copy)]
struct Origin<'a> {
    file: &'a Path,
    base: &'a Path,
}

impl Origin<'_> {
    fn rule(&self, effect: RuleEffect, tool: RuleTool, pattern: Option<String>) -> UserRule {
        UserRule {
            effect,
            tool,
            pattern: pattern.filter(|p| p != "*" && p != "**"),
            base: self.base.to_path_buf(),
            origin: self.file.to_path_buf(),
        }
    }
}

/// A pattern that covers at least what the regular expression matches. `None` covers everything.
fn widened(regex: &str) -> Option<String> {
    let prefix = literal_prefix(regex);
    (!prefix.trim().is_empty() && !has_alternatives(regex)).then(|| format!("{prefix}*"))
}

/// The plain text at the start of a regular expression.
fn literal_prefix(regex: &str) -> String {
    let mut out = String::new();
    let mut chars = regex.trim_start_matches('^').chars().peekable();
    while let Some(c) = chars.next() {
        let literal = match c {
            '\\' => chars.next().filter(|escaped| !escaped.is_alphanumeric()),
            '.' | '[' | '(' | '{' | '*' | '+' | '?' | '$' | '^' | ')' | ']' | '|' => None,
            c => Some(c),
        };
        // A quantifier can make the character before it optional.
        let optional = matches!(chars.peek(), Some('*' | '?' | '{'));
        match literal.filter(|_| !optional) {
            Some(c) => out.push(c),
            None => break,
        }
    }
    out
}

/// Whether the expression is a choice at its top level, so that its start is only one of the options.
fn has_alternatives(regex: &str) -> bool {
    let mut depth = 0_i32;
    let mut chars = regex.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '(' => depth += 1,
            ')' => depth -= 1,
            '|' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>> {
    crate::files::list(dir, "json")
}
