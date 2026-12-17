//! The bridge protocol for agents that load a JavaScript shim (`docs/bridge.md`).

use std::sync::Arc;

use cm_core::adapter::Env;
use cm_core::agent::{Capabilities, ReplaceScope};
use cm_core::event::{HookEffects, HookEvent, Payload, ToolKind, Verdict};
use cm_core::project::Project;
use cm_core::{Result, SessionId};
use serde_json::{Map, Value, json};

use crate::catalog::{self, INSTRUCTIONS};
use crate::core::{CallRequest, Core, Protocol};
use crate::host::{Host, bridge_cwd};
use crate::wire::Line;
use crate::{HookHandler, ToolReply};

const VERSION: u64 = 1;

pub struct Bridge {
    hook: Arc<HookHandler>,
}

impl Bridge {
    pub fn new(hook: HookHandler) -> Self {
        Self { hook: Arc::new(hook) }
    }
}

impl Protocol for Bridge {
    fn handle(&self, core: &Arc<Core>, line: Line) {
        let message: Value = match line {
            Line::TooLong => return refuse(core, &Value::Null, "the message is longer than 64 MiB"),
            Line::Message(bytes) if bytes.trim_ascii().is_empty() => return,
            Line::Message(bytes) => match serde_json::from_slice(&bytes) {
                Ok(message) => message,
                Err(e) => return refuse(core, &Value::Null, &format!("the line is not JSON: {e}")),
            },
        };
        let id = message.get("id").cloned().unwrap_or_default();
        if message.get("v").and_then(Value::as_u64) != Some(VERSION) {
            return refuse(core, &id, &format!("this bridge needs `v` {VERSION}"));
        }
        let kind = message.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind == "cancel" {
            return core.cancel(&id.to_string());
        }
        if id.is_null() {
            return refuse(core, &id, "the message has no `id`");
        }
        match kind {
            "hello" => core.frames.send(&ok(
                &id,
                &json!({ "instructions": INSTRUCTIONS, "tools": tools() }),
            )),
            "event" => self.event(core, id, message),
            "call" => call(core, &id, message),
            "bye" => {
                core.frames.send(&ok(&id, &json!({})));
                core.stop();
            }
            other => refuse(core, &id, &format!("no message type `{other}`")),
        }
    }
}

/// The catalogue without the fields that only MCP hosts read.
fn tools() -> Vec<Value> {
    let keep = |tool: &Value| {
        let fields = ["name", "description", "inputSchema"].map(|k| (k.to_owned(), tool[k].clone()));
        Value::Object(Map::from_iter(fields))
    };
    catalog::tools()
        .as_array()
        .into_iter()
        .flatten()
        .map(keep)
        .collect()
}

impl Bridge {
    fn event(&self, core: &Arc<Core>, id: Value, message: Value) {
        let hook = Arc::clone(&self.hook);
        let worker = Arc::clone(core);
        let session = message.get("session").and_then(Value::as_str).unwrap_or_default();
        // The key keeps the events of one session in order.
        core.pool.submit(Some(session.to_owned()), move || {
            let core = worker;
            let (effects, project) = match run_hook(&core.host, &hook, &message) {
                Ok(done) => done,
                Err(e) => {
                    // A hook never breaks the agent's tool call (HK-1).
                    eprintln!("context-mode-rs: {e}");
                    (HookEffects::default(), None)
                }
            };
            core.frames
                .send(&ok(&id, &json!({ "effects": to_json(effects) })));
            if let Some(project) = project {
                core.index_soon(project);
            }
        });
    }
}

/// The effects, and the project when the event may have stored text that waits for its index.
fn run_hook(host: &Host, hook: &HookHandler, message: &Value) -> Result<(HookEffects, Option<Project>)> {
    let adapter = &host.services.adapter;
    let env = Env {
        cwd: bridge_cwd(message)?,
        ..host.env.clone()
    };
    let Some(mut event) = adapter.decode(message, &env)? else {
        return Ok((HookEffects::default(), None));
    };
    event.cwd.clone_from(&env.cwd);
    if let Some(session) = message.get("session").and_then(Value::as_str) {
        event.session = SessionId::new(session);
    }
    let effects = hook(&host.services, &env, &event)?;
    let stored = matches!(event.payload, Payload::PostTool { .. })
        .then(|| Project::resolve(&env.cwd, &host.services.home).ok())
        .flatten();
    Ok((lower(adapter.profile().capabilities, &event, effects), stored))
}

/// Lower what this host cannot express. A lost `Replace` or `Rewrite` leaves the call as it was.
fn lower(can: Capabilities, event: &HookEvent, effects: HookEffects) -> HookEffects {
    let replace = match can.replace {
        ReplaceScope::All => true,
        ReplaceScope::None => false,
        ReplaceScope::McpOnly => matches!(
            &event.payload,
            Payload::PostTool { call, .. } if matches!(call.kind, ToolKind::ForeignMcp { .. })
        ),
    };
    let verdict = match effects.verdict {
        Verdict::Ask { reason } if !can.ask => Verdict::Deny { reason },
        Verdict::Replace { .. } if !replace => Verdict::Continue,
        Verdict::Rewrite { .. } if !can.rewrite => Verdict::Continue,
        other => other,
    };
    let verdict = match verdict {
        Verdict::Deny { .. } if !can.deny => Verdict::Continue,
        other => other,
    };
    HookEffects {
        verdict,
        inject: effects.inject.filter(|_| can.inject),
    }
}

fn to_json(effects: HookEffects) -> Value {
    let mut out = match effects.verdict {
        Verdict::Continue => json!({ "verdict": "continue" }),
        Verdict::Deny { reason } => json!({ "verdict": "deny", "reason": reason }),
        Verdict::Ask { reason } => json!({ "verdict": "ask", "reason": reason }),
        Verdict::Rewrite { input } => json!({ "verdict": "rewrite", "input": input }),
        Verdict::Replace { text } => json!({ "verdict": "replace", "text": text }),
    };
    if let (Some(inject), Some(map)) = (effects.inject, out.as_object_mut()) {
        map.insert("inject".to_owned(), inject.into());
    }
    out
}

fn call(core: &Arc<Core>, id: &Value, mut message: Value) {
    let Some(tool) = message.get("tool").and_then(Value::as_str).map(str::to_owned) else {
        return refuse(core, id, "a call needs `tool`");
    };
    let args = message.get_mut("args").map(Value::take).unwrap_or_default();
    let reply_id = id.clone();
    let started = core.call(CallRequest {
        id: id.to_string(),
        tool,
        args,
        context: move |host: &Host, _: &str| host.bridge_ctx(&message),
        send: move |core: &Core, reply: ToolReply, cancelled: bool| {
            if cancelled {
                refuse(core, &reply_id, "CANCELLED: the call was cancelled");
            } else {
                let body = json!({ "blocks": reply.blocks, "isError": reply.is_error });
                core.frames.send(&ok(&reply_id, &body));
            }
        },
    });
    if !started {
        refuse(core, id, "a call with this `id` is still running");
    }
}

fn ok(id: &Value, body: &Value) -> Value {
    let mut out = json!({ "v": VERSION, "id": id, "ok": true });
    if let (Some(out), Some(body)) = (out.as_object_mut(), body.as_object()) {
        out.extend(body.clone());
    }
    out
}

fn refuse(core: &Core, id: &Value, error: &str) {
    core.frames
        .send(&json!({ "v": VERSION, "id": id, "ok": false, "error": error }));
}
