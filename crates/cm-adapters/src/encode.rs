//! From our effects to the native reply.

use cm_core::AgentId;
use cm_core::agent::{AgentProfile, ReplaceScope};
use cm_core::event::{HookEffects, HookEvent, HostReply, Payload, ToolCall, ToolKind, ToolOutcome, Verdict};
use serde_json::{Map, Value, json};

use crate::outcome::{from_failure_event, with_text};

pub(crate) fn encode(agent: &AgentProfile, event: &HookEvent, effects: &HookEffects) -> HostReply {
    let inject = effects
        .inject
        .as_deref()
        .filter(|text| agent.capabilities.inject && !text.is_empty() && event.payload != Payload::PreCompact);
    let verdict = lower(agent, &event.payload, &effects.verdict);
    if agent.in_process {
        return json_reply(for_shim(&verdict, inject));
    }
    match agent.id {
        AgentId::Kiro => kiro(&event.payload, &verdict, inject),
        AgentId::Gemini => json_reply(gemini(&event.payload, &verdict, inject)),
        AgentId::CopilotCli => json_reply(copilot(&event.payload, &verdict, inject)),
        _ => json_reply(claude_like(agent.id, &event.payload, &verdict, inject)),
    }
}

/// What the agent can express at this event. `Ask` becomes `Deny`. Anything else that has no channel becomes
/// `Continue`.
fn lower(agent: &AgentProfile, payload: &Payload, verdict: &Verdict) -> Verdict {
    let can = agent.capabilities;
    match (payload, verdict) {
        (Payload::PreTool { .. }, Verdict::Deny { .. }) if can.deny => verdict.clone(),
        (Payload::PreTool { .. }, Verdict::Ask { .. }) if can.ask => verdict.clone(),
        (Payload::PreTool { .. }, Verdict::Ask { reason }) if can.deny => Verdict::Deny {
            reason: reason.clone(),
        },
        (Payload::PreTool { .. }, Verdict::Rewrite { .. }) if can.rewrite => verdict.clone(),
        (Payload::PostTool { call, result }, Verdict::Replace { .. }) if can_replace(agent, call, result) => {
            verdict.clone()
        }
        _ => Verdict::Continue,
    }
}

fn can_replace(agent: &AgentProfile, call: &ToolCall, result: &ToolOutcome) -> bool {
    let in_scope = match agent.capabilities.replace {
        ReplaceScope::None => false,
        ReplaceScope::McpOnly => matches!(call.kind, ToolKind::ForeignMcp { .. }),
        ReplaceScope::All => true,
    };
    in_scope && result.text_only && !from_failure_event(result)
}

fn json_reply(fields: Map<String, Value>) -> HostReply {
    let stdout = if fields.is_empty() {
        String::new()
    } else {
        Value::Object(fields).to_string()
    };
    HostReply {
        stdout,
        ..HostReply::default()
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Map<String, Value> {
    fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

/// Claude Code, Codex, Qwen, VS Code and ZCode put everything into `hookSpecificOutput`.
fn claude_like(
    agent: AgentId,
    payload: &Payload,
    verdict: &Verdict,
    inject: Option<&str>,
) -> Map<String, Value> {
    let name = match payload {
        Payload::SessionStart { .. } => "SessionStart",
        Payload::Prompt { .. } => "UserPromptSubmit",
        Payload::PreTool { .. } => "PreToolUse",
        Payload::PostTool { result, .. } if from_failure_event(result) => "PostToolUseFailure",
        Payload::PostTool { .. } => "PostToolUse",
        Payload::PreCompact => "PreCompact",
    };
    let mut reply = Map::new();
    let mut output = Map::new();
    match verdict {
        Verdict::Continue => {}
        Verdict::Deny { reason } => output.extend(permission("deny", reason)),
        Verdict::Ask { reason } => output.extend(permission("ask", reason)),
        Verdict::Rewrite { input } => output.extend(object([
            ("permissionDecision", "allow".into()),
            ("updatedInput", input.clone()),
        ])),
        // Codex has no field for a new result. This form puts `reason` in its place without an error mark.
        Verdict::Replace { text } if agent == AgentId::Codex => reply.extend(object([
            ("continue", false.into()),
            ("stopReason", "The full result is stored".into()),
            ("reason", text.as_str().into()),
        ])),
        Verdict::Replace { text } => {
            if let Payload::PostTool { call, result } = payload {
                output.insert("updatedToolOutput".to_owned(), claude_result(call, result, text));
            }
        }
    }
    if let Some(text) = inject {
        output.insert("additionalContext".to_owned(), text.into());
    }
    if !output.is_empty() {
        let mut named = object([("hookEventName", name.into())]);
        named.extend(output);
        reply.insert("hookSpecificOutput".to_owned(), named.into());
    }
    reply
}

fn permission(decision: &str, reason: &str) -> Map<String, Value> {
    object([
        ("permissionDecision", decision.into()),
        ("permissionDecisionReason", reason.into()),
    ])
}

/// Claude Code checks the shape per tool. For an MCP tool it wants the content blocks and not the object around them.
fn claude_result(call: &ToolCall, result: &ToolOutcome, text: &str) -> Value {
    let mut new = with_text(&result.raw, text);
    if matches!(call.kind, ToolKind::ForeignMcp { .. })
        && let Some(content) = new.get_mut("content").filter(|c| c.is_array())
    {
        return content.take();
    }
    new
}

fn gemini(payload: &Payload, verdict: &Verdict, inject: Option<&str>) -> Map<String, Value> {
    let mut reply = match verdict {
        // After a tool, a denial puts its reason in place of the result.
        Verdict::Deny { reason: text } | Verdict::Replace { text } => {
            object([("decision", "deny".into()), ("reason", text.as_str().into())])
        }
        _ => Map::new(),
    };
    let name = match payload {
        Payload::SessionStart { .. } => "SessionStart",
        Payload::Prompt { .. } => "BeforeAgent",
        Payload::PostTool { .. } => "AfterTool",
        Payload::PreTool { .. } | Payload::PreCompact => return reply,
    };
    if let Some(text) = inject {
        let output = json!({"hookEventName": name, "additionalContext": text});
        reply.insert("hookSpecificOutput".to_owned(), output);
    }
    reply
}

fn copilot(payload: &Payload, verdict: &Verdict, inject: Option<&str>) -> Map<String, Value> {
    let mut reply = match (verdict, payload) {
        (Verdict::Deny { reason }, _) => permission("deny", reason),
        (Verdict::Replace { text }, Payload::PostTool { result, .. }) => {
            let mut new = result.raw.as_object().cloned().unwrap_or_default();
            new.retain(|k, _| !matches!(k.as_str(), "result_type" | "text_result_for_llm"));
            new.insert("resultType".to_owned(), "success".into());
            new.insert("textResultForLlm".to_owned(), text.as_str().into());
            object([("modifiedResult", new.into())])
        }
        _ => Map::new(),
    };
    if let Some(text) = inject {
        reply.insert("additionalContext".to_owned(), text.into());
    }
    reply
}

/// Kiro reads the exit code, stderr for a denial, and plain stdout at the two events that add context.
fn kiro(payload: &Payload, verdict: &Verdict, inject: Option<&str>) -> HostReply {
    if let Verdict::Deny { reason } = verdict {
        return HostReply {
            stderr: format!("{reason}\n"),
            exit: 2,
            ..HostReply::default()
        };
    }
    let adds_context = matches!(payload, Payload::SessionStart { .. } | Payload::Prompt { .. });
    HostReply {
        stdout: inject.filter(|_| adds_context).unwrap_or_default().to_owned(),
        ..HostReply::default()
    }
}

/// The `effects` object of `docs/bridge.md`.
fn for_shim(verdict: &Verdict, inject: Option<&str>) -> Map<String, Value> {
    let mut reply = match verdict {
        Verdict::Continue => object([("verdict", "continue".into())]),
        Verdict::Deny { reason } => object([("verdict", "deny".into()), ("reason", reason.as_str().into())]),
        Verdict::Ask { reason } => object([("verdict", "ask".into()), ("reason", reason.as_str().into())]),
        Verdict::Rewrite { input } => object([("verdict", "rewrite".into()), ("input", input.clone())]),
        Verdict::Replace { text } => object([("verdict", "replace".into()), ("text", text.as_str().into())]),
    };
    if let Some(text) = inject {
        reply.insert("inject".to_owned(), text.into());
    }
    reply
}
