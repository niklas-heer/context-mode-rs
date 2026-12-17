//! Native formats of the eleven agents, one module each.
//!
//! The shapes come from each agent's public hook documentation as of December 2026. Every module names its page.
//! Compare them with `docs/adapters.md` when that file exists, and correct the module, not the tests.

use serde_json::{Map, Value, json};

use crate::agent::{Effect, Host, Site};
use crate::proc::Finished;

pub mod claude_code;
pub mod codex;
pub mod copilot_cli;
pub mod gemini;
pub mod kiro;
pub mod omp;
pub mod opencode;
pub mod pi;
pub mod qwen;
pub mod vscode;
pub mod zcode;

/// In the order of the table in section 10.
pub static ALL: [&dyn Host; 11] = [
    &claude_code::ClaudeCode,
    &codex::Codex,
    &gemini::Gemini,
    &qwen::Qwen,
    &copilot_cli::CopilotCli,
    &vscode::VsCode,
    &kiro::Kiro,
    &zcode::ZCode,
    &pi::Pi,
    &omp::Omp,
    &opencode::OpenCode,
];

#[track_caller]
pub fn by_id(id: &str) -> &'static dyn Host {
    ALL.into_iter()
        .find(|h| h.id() == id)
        .unwrap_or_else(|| panic!("unknown agent {id}"))
}

/// Agents that start a process per hook.
pub fn with_hooks() -> impl Iterator<Item = &'static dyn Host> {
    ALL.into_iter().filter(|h| !h.in_process())
}

/// `effects` of a bridge reply.
pub fn bridge_effect(effects: &Value) -> Effect {
    let text = |key: &str| effects[key].as_str().map(str::to_owned);
    let mut effect = Effect {
        inject: text("inject"),
        ..Effect::default()
    };
    match effects["verdict"].as_str() {
        Some("continue") => {}
        Some("deny") => effect.deny = text("reason"),
        Some("ask") => effect.ask = text("reason"),
        Some("rewrite") => effect.rewrite = Some(effects["input"].clone()),
        Some("replace") => effect.replace = text("text"),
        _ => panic!("unknown verdict: {effects}"),
    }
    effect
}

/// The fields that Claude Code introduced and most agents share.
fn base(site: &Site<'_>, event: &str, fields: Value) -> Value {
    let mut all = Map::from_iter([
        ("session_id".to_owned(), json!(site.session)),
        (
            "transcript_path".to_owned(),
            json!(format!("/nonexistent/{}.jsonl", site.session)),
        ),
        ("cwd".to_owned(), json!(site.cwd)),
        ("hook_event_name".to_owned(), json!(event)),
    ]);
    if let Some((id, kind)) = site.subagent {
        all.insert("agent_id".to_owned(), json!(id));
        all.insert("agent_type".to_owned(), json!(kind));
    }
    if let Value::Object(fields) = fields {
        all.extend(fields);
    }
    Value::Object(all)
}

/// `AskUserQuestion` and its relatives.
fn questions(question: &str, options: &[String]) -> Value {
    let options: Vec<Value> = options
        .iter()
        .map(|o| json!({"label": o, "description": format!("choose {o}")}))
        .collect();
    json!({"questions": [{"question": question, "header": "Choice", "options": options, "multiSelect": false}]})
}

/// Stdout as JSON. An empty output is `null`. Anything else on stdout or another exit code breaks the agent.
#[track_caller]
fn json_output(output: &Finished) -> Value {
    assert_eq!(output.code, Some(0), "stderr: {}", output.err());
    let text = output.out();
    if text.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {text}"))
}

/// Reads the decision and context fields, inside `hookSpecificOutput` or next to it.
fn decision(reply: &Value) -> Effect {
    let field = |key: &str| {
        let inner = &reply["hookSpecificOutput"][key];
        if inner.is_null() {
            reply[key].clone()
        } else {
            inner.clone()
        }
    };
    let text = |key: &str| field(key).as_str().map(str::to_owned);
    let mut effect = Effect {
        inject: text("additionalContext").filter(|t| !t.is_empty()),
        rewrite: Some(field("updatedInput")).filter(|v| !v.is_null()),
        ..Effect::default()
    };
    let reason = text("permissionDecisionReason").or_else(|| text("reason"));
    match text("permissionDecision").or_else(|| text("decision")).as_deref() {
        Some("deny" | "block") => effect.deny = Some(reason.unwrap_or_default()),
        Some("ask") => effect.ask = Some(reason.unwrap_or_default()),
        _ => {}
    }
    effect
}

/// A block after the tool ran replaces the result with the reason on some agents.
fn block_is_replacement(mut effect: Effect) -> Effect {
    effect.replace = effect.deny.take();
    effect
}
