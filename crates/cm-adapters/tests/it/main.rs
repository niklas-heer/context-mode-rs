//! The adapters through their public entry point. Every payload here is written from the agents' public
//! documentation, see `docs/adapters.md`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value
)]

mod decode;
mod encode;
mod places;
mod rules;
mod subagents;

use std::path::Path;
use std::sync::Arc;

use cm_core::AgentId;
use cm_core::adapter::{Adapter, Env};
use cm_core::event::{HookEvent, Payload, ToolCall, ToolOutcome};
use serde_json::{Value, json};

fn adapter(agent: AgentId) -> Arc<dyn Adapter> {
    cm_adapters::adapter(agent).unwrap()
}

fn env(home: &Path) -> Env {
    Env {
        cwd: home.to_path_buf(),
        home: home.to_path_buf(),
        ..Env::default()
    }
}

fn decode(agent: AgentId, raw: &Value) -> HookEvent {
    adapter(agent)
        .decode(raw, &env(Path::new("/nowhere")))
        .unwrap()
        .expect("an event we handle")
}

fn ignored(agent: AgentId, raw: &Value) -> bool {
    adapter(agent)
        .decode(raw, &env(Path::new("/nowhere")))
        .unwrap()
        .is_none()
}

fn call(event: &HookEvent) -> &ToolCall {
    match &event.payload {
        Payload::PreTool { call } | Payload::PostTool { call, .. } => call,
        other => panic!("{other:?} has no call"),
    }
}

fn result(event: &HookEvent) -> &ToolOutcome {
    match &event.payload {
        Payload::PostTool { result, .. } => result,
        other => panic!("{other:?} has no result"),
    }
}

/// An event of the agents that use the field names of Claude Code.
fn snake(name: &str, more: Value) -> Value {
    let mut raw = json!({"session_id": "s-1", "cwd": "/work/app", "hook_event_name": name});
    merge(&mut raw, more);
    raw
}

/// An event that a JavaScript shim forwards.
fn shim(name: &str, payload: Value) -> Value {
    json!({"name": name, "cwd": "/work/app", "session": "s-1", "payload": payload})
}

fn merge(into: &mut Value, more: Value) {
    let Value::Object(more) = more else {
        panic!("not an object");
    };
    into.as_object_mut().unwrap().extend(more);
}
