//! From a native event to ours.

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::agent::AgentProfile;
use cm_core::context::SessionId;
use cm_core::error::Code;
use cm_core::event::{HookEvent, Payload, StartSource, Subagent, ToolCall, ToolKind};
use cm_core::project::is_checkout;
use cm_core::{AgentId, Error, Result};
use serde_json::Value;

use crate::wire::{self, Kind};
use crate::{classify, codex, outcome, paths, subagent};

pub(crate) fn decode(agent: &AgentProfile, raw: &Value, env: &Env) -> Result<Option<HookEvent>> {
    let Some(wire) = wire::read(agent.id, raw) else {
        return Ok(None);
    };
    let cwd = event_cwd(agent, wire.cwd, env)?;
    let call = || ToolCall {
        host_name: wire.tool.to_owned(),
        kind: classify::classify(agent, wire.tool, &wire.input),
        input: wire.input.clone(),
    };
    let payload = match wire.kind {
        Kind::SessionStart => Payload::SessionStart {
            source: start_source(wire.source),
        },
        Kind::Compacting => Payload::SessionStart {
            source: StartSource::Compact,
        },
        Kind::Prompt => Payload::Prompt {
            text: wire.prompt.clone(),
        },
        Kind::PreCompact => Payload::PreCompact,
        Kind::PreTool => Payload::PreTool { call: call() },
        Kind::PostTool => {
            let call = call();
            let mut result = outcome::outcome(&wire, &call.kind, outcome::exit_code_of(agent.id));
            if let ToolKind::Shell { .. } = call.kind {
                match agent.id {
                    AgentId::ClaudeCode => result.cut = outcome::cut(raw, &result.raw),
                    AgentId::Codex => codex::complete(raw, &mut result),
                    _ => {}
                }
            }
            Payload::PostTool { call, result }
        }
    };
    let subagent = wire.agent_id.map(|id| Subagent {
        id: id.to_owned(),
        kind: wire.agent_type.map(str::to_owned),
        route: subagent::route(agent, wire.agent_type, &payload, env, &cwd),
    });
    Ok(Some(HookEvent {
        session: SessionId::new(wire.session),
        cwd,
        call_id: wire.call_id.map(str::to_owned),
        subagent,
        payload,
    }))
}

/// The directory in the event.
///
/// Claude Code and ZCode follow the shell into subdirectories, while their MCP server stays at the project
/// directory. Without git that would give two stores, so the project directory wins there.
fn event_cwd(agent: &AgentProfile, cwd: &str, env: &Env) -> Result<PathBuf> {
    let cwd = Path::new(cwd);
    if !cwd.is_absolute() {
        let message = format!("the {} event has no absolute cwd", agent.label);
        return Err(Error::new(Code::NoProject, message));
    }
    let project = paths::project_variable(agent.id)
        .and_then(|name| env.var(name))
        .map(Path::new);
    let project = project.filter(|p| cwd.starts_with(p) && *p != cwd);
    let in_git = || cwd.ancestors().any(is_checkout);
    Ok(project.filter(|_| !in_git()).unwrap_or(cwd).to_path_buf())
}

fn start_source(source: &str) -> StartSource {
    match source {
        "resume" | "fork" | "reload" => StartSource::Resume,
        "clear" => StartSource::Clear,
        "compact" => StartSource::Compact,
        _ => StartSource::Startup,
    }
}
