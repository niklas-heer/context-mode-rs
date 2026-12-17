//! How a subagent can get stored output back (HK-8).

use std::path::{Path, PathBuf};

use cm_core::AgentId;
use cm_core::adapter::Env;
use cm_core::agent::AgentProfile;
use cm_core::event::{Payload, Route, ToolKind};

use crate::classify::names_us;
use crate::files::front_matter;
use crate::paths::{config_dir, project_dirs};

/// From the tool list of the agent definition. Without a definition, the call itself is the evidence.
pub(crate) fn route(
    agent: &AgentProfile,
    kind: Option<&str>,
    payload: &Payload,
    env: &Env,
    cwd: &Path,
) -> Route {
    let from_definition = kind.and_then(|kind| {
        defined(agent, kind, env, cwd).or_else(|| all_tools(agent.id, kind).then_some(Route::Tools))
    });
    if let Some(route) = from_definition {
        return route;
    }
    match payload {
        Payload::PreTool { call } | Payload::PostTool { call, .. } => match call.kind {
            ToolKind::Own { .. } => Route::Tools,
            ToolKind::Shell { .. } => Route::Shell,
            ToolKind::Read { .. } => Route::Read,
            _ => Route::None,
        },
        _ => Route::None,
    }
}

/// Built-in types that inherit every tool we need.
fn all_tools(agent: AgentId, kind: &str) -> bool {
    let types: &[&str] = match agent {
        AgentId::ClaudeCode => &["general-purpose", "claude", "Explore", "Plan"],
        AgentId::Codex => &["default", "worker", "explorer"],
        AgentId::Qwen => &["general-purpose"],
        _ => &[],
    };
    types.contains(&kind)
}

fn defined(agent: &AgentProfile, kind: &str, env: &Env, cwd: &Path) -> Option<Route> {
    let user = config_dir(agent.id, env).join("agents");
    let project = |dir: &str| {
        project_dirs(cwd, &env.home)
            .map(move |p| p.join(dir))
            .collect::<Vec<_>>()
    };
    match agent.id {
        AgentId::ClaudeCode | AgentId::Qwen => {
            let dirs = project(if agent.id == AgentId::Qwen {
                ".qwen/agents"
            } else {
                ".claude/agents"
            });
            dirs.into_iter().chain([user]).find_map(|dir| {
                let mut files = Vec::new();
                markdown_files(&dir, 0, &mut files);
                files.iter().find_map(|file| {
                    let fields = front_matter(&cm_core::files::read_text(file).ok()?);
                    let named = fields.get("name").is_some_and(|n| n.iter().any(|n| n == kind));
                    named.then(|| from_list(agent, &fields))
                })
            })
        }
        AgentId::CopilotCli | AgentId::VsCode => {
            let user = env.home.join(".copilot/agents");
            project(".github/agents")
                .into_iter()
                .chain([user])
                .find_map(|dir| {
                    let file = plain_name(kind).then(|| dir.join(format!("{kind}.agent.md")))?;
                    let text = cm_core::files::read_text(&file).ok()?;
                    Some(from_list(agent, &front_matter(&text)))
                })
        }
        // Codex roles inherit the MCP servers of the session.
        AgentId::Codex => project(".codex/agents")
            .into_iter()
            .chain([user])
            .any(|dir| plain_name(kind) && dir.join(format!("{kind}.toml")).is_file())
            .then_some(Route::Tools),
        _ => None,
    }
}

/// The type comes from the event and becomes a file name.
fn plain_name(kind: &str) -> bool {
    !kind.contains(['/', '\\']) && !kind.starts_with('.')
}

fn markdown_files(dir: &Path, depth: u8, files: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut paths: Vec<_> = entries.map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.extension().is_some_and(|e| e == "md") {
            files.push(path);
        } else if depth < 4 && path.is_dir() {
            markdown_files(&path, depth + 1, files);
        }
    }
}

fn from_list(agent: &AgentProfile, fields: &std::collections::BTreeMap<String, Vec<String>>) -> Route {
    let list = |key: &str| {
        let entries = fields.get(key).into_iter().flatten();
        entries
            .map(|e| e.split('(').next().unwrap_or_default().trim())
            .collect::<Vec<_>>()
    };
    let tools = list("tools");
    let removed = list("disallowedTools");
    let is = |entry: &str, names: &[&str], alias: &[&str]| {
        names.contains(&entry) || alias.iter().any(|a| entry.eq_ignore_ascii_case(a))
    };
    let allows = |test: &dyn Fn(&str) -> bool| {
        let listed = tools.is_empty() || tools.iter().any(|t| *t == "*" || test(t));
        listed && !removed.iter().any(|t| *t == "*" || test(t))
    };
    if allows(&reaches_us) {
        Route::Tools
    } else if allows(&|t| is(t, agent.shell_tools, &["bash", "shell", "execute"])) {
        Route::Shell
    } else if allows(&|t| is(t, agent.read_tools, &["read"])) {
        Route::Read
    } else {
        Route::None
    }
}

/// Our server as a whole, or one of the two tools that return stored text.
fn reaches_us(entry: &str) -> bool {
    let one_of_ours = entry.contains("ctx_");
    let returns_text = ["ctx_search", "ctx_execute", "ctx_*"]
        .iter()
        .any(|t| entry.ends_with(t));
    entry == "mcp__*" || (names_us(entry) && (returns_text || !one_of_ours))
}
