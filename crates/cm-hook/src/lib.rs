//! One hook event from stdin to reply: decode, gate, redact, policy, store, encode.

mod highlights;
mod post;
mod pre;
mod redaction;
mod replacement;
mod session;
mod source;

use cm_core::adapter::Env;
use cm_core::agent::AgentProfile;
use cm_core::consts::{HOOK_INPUT_MAX, NAME};
use cm_core::event::{HookEffects, HookEvent, HostReply, Payload};
use cm_core::project::Project;
use cm_core::services::Services;
use cm_core::{AgentId, Error, RequestCtx, Result};
use serde_json::Value;

/// Never fails. Any internal problem gives the agent's "continue" reply (HK-1).
pub fn run(services: &Services, env: &Env, stdin: &[u8], now_ms: i64) -> HostReply {
    let raw = match parse(stdin) {
        Ok(raw) => raw,
        Err(problem) => return neutral(services, HostReply::default(), &problem),
    };
    // Two agents can share one hook file. The payload tells which of them sent this event.
    let of_sender = services.adapter.for_event(&raw).map(|adapter| Services {
        adapter,
        ..services.clone()
    });
    let services = of_sender.as_ref().unwrap_or(services);
    let event = match services.adapter.decode(&raw, env) {
        Ok(Some(event)) => event,
        Ok(None) => return HostReply::default(),
        Err(problem) => return neutral(services, HostReply::default(), &problem),
    };
    match handle(services, env, &event, now_ms) {
        Ok(effects) => services.adapter.encode(&event, &effects),
        Err(problem) => {
            let reply = services.adapter.encode(&event, &HookEffects::default());
            neutral(services, reply, &problem)
        }
    }
}

fn parse(stdin: &[u8]) -> Result<Value> {
    if stdin.len() > HOOK_INPUT_MAX {
        return Err(Error::invalid("the hook event is larger than 64 MiB"));
    }
    // Some agents cut output in the middle of a character. The rest of the event is still good.
    let text = String::from_utf8_lossy(stdin);
    serde_json::from_str(&text).map_err(|e| Error::invalid(format!("the hook event is not JSON: {e}")))
}

/// The reply that lets the agent continue. The problem goes to stderr where that is only a log.
fn neutral(services: &Services, mut reply: HostReply, problem: &Error) -> HostReply {
    let logs_stderr = matches!(
        services.adapter.profile().id,
        AgentId::ClaudeCode | AgentId::Codex | AgentId::Gemini | AgentId::Qwen | AgentId::ZCode
    );
    if logs_stderr {
        reply.stderr = format!("{NAME}: {problem}\n");
    }
    reply
}

/// The pipeline on a decoded event. The bridge uses it for agents that run in process.
pub fn handle(services: &Services, env: &Env, event: &HookEvent, now_ms: i64) -> Result<HookEffects> {
    let project = Project::resolve(&event.cwd, &services.home)?;
    let agent = services.adapter.profile();
    let mut ctx = RequestCtx::new(agent.id, project, event.session.clone(), now_ms);
    ctx.call_id.clone_from(&event.call_id);
    ctx.subagent = event.subagent.as_ref().map(|s| s.id.clone());
    let hook = Hook {
        services,
        env,
        agent,
        ctx,
        event,
    };
    match &event.payload {
        Payload::PreTool { call } => hook.before_tool(call),
        Payload::PostTool { call, result } => hook.after_tool(call, result),
        Payload::SessionStart { source } => hook.session_start(*source),
        Payload::Prompt { text } => hook.prompt(text),
        Payload::PreCompact => hook.before_compaction(),
    }
}

/// One event on its way through the pipeline.
struct Hook<'a> {
    services: &'a Services,
    env: &'a Env,
    agent: &'static AgentProfile,
    ctx: RequestCtx,
    event: &'a HookEvent,
}
