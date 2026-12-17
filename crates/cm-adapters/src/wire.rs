//! The fields of one native event, whatever the agent calls them.

use cm_core::AgentId;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    SessionStart,
    /// The host asks for text to keep while it compacts.
    Compacting,
    Prompt,
    PreTool,
    PostTool,
    PreCompact,
}

#[derive(Debug)]
pub(crate) struct Wire<'a> {
    pub kind: Kind,
    pub session: &'a str,
    pub cwd: &'a str,
    pub call_id: Option<&'a str>,
    pub agent_id: Option<&'a str>,
    pub agent_type: Option<&'a str>,
    pub source: &'a str,
    pub prompt: String,
    pub tool: &'a str,
    pub input: Value,
    pub result: Option<&'a Value>,
    /// Text of a failed call. The agent sends it in place of the result.
    pub error: Option<String>,
    /// The result says that the call failed.
    pub failed: bool,
}

/// The agent that wrote this event. Only Copilot CLI and VS Code share a hook file.
pub(crate) fn sender(configured: AgentId, raw: &Value) -> AgentId {
    let vscode = raw.get("hook_event_name").is_some() && raw.get("timestamp").is_some_and(Value::is_string);
    let copilot = raw.get("sessionId").is_some();
    match configured {
        AgentId::CopilotCli if vscode => AgentId::VsCode,
        AgentId::VsCode if copilot => AgentId::CopilotCli,
        same => same,
    }
}

/// `None` for an event we do not handle.
pub(crate) fn read(agent: AgentId, raw: &Value) -> Option<Wire<'_>> {
    let fields = raw.as_object()?;
    match agent {
        AgentId::CopilotCli if !fields.contains_key("hook_event_name") => copilot(fields),
        AgentId::Pi | AgentId::Omp => pi(fields),
        AgentId::OpenCode => opencode(fields),
        _ => snake_case(fields),
    }
}

fn text<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    fields.get(key)?.as_str().filter(|s| !s.is_empty())
}

fn base<'a>(kind: Kind, fields: &'a Map<String, Value>, session: &str) -> Wire<'a> {
    Wire {
        kind,
        session: text(fields, session).unwrap_or_default(),
        cwd: text(fields, "cwd").unwrap_or_default(),
        call_id: None,
        agent_id: None,
        agent_type: None,
        source: text(fields, "source").unwrap_or_default(),
        prompt: text(fields, "prompt").unwrap_or_default().to_owned(),
        tool: "",
        input: Value::Null,
        result: None,
        error: None,
        failed: false,
    }
}

/// Claude Code, Codex, Gemini, Qwen, VS Code, Kiro, ZCode, and Copilot CLI when its hook names are in PascalCase.
fn snake_case(fields: &Map<String, Value>) -> Option<Wire<'_>> {
    let name = text(fields, "hook_event_name")?;
    let kind = match name {
        "SessionStart" | "sessionStart" | "agentSpawn" | "AgentSpawn" => Kind::SessionStart,
        "UserPromptSubmit" | "userPromptSubmit" | "UserPromptSubmitted" | "BeforeAgent" => Kind::Prompt,
        "PreToolUse" | "preToolUse" | "BeforeTool" => Kind::PreTool,
        "PostToolUse" | "postToolUse" | "AfterTool" | "PostToolUseFailure" => Kind::PostTool,
        "PreCompact" | "preCompact" | "PreCompress" => Kind::PreCompact,
        _ => return None,
    };
    let result = fields.get("tool_response").or_else(|| fields.get("tool_result"));
    let error = (name == "PostToolUseFailure").then(|| error_text(fields.get("error").or(result)));
    Some(Wire {
        call_id: text(fields, "tool_use_id"),
        agent_id: text(fields, "agent_id"),
        agent_type: text(fields, "agent_type"),
        tool: text(fields, "tool_name").unwrap_or_default(),
        input: fields.get("tool_input").cloned().unwrap_or_default(),
        failed: error.is_some() || result.is_some_and(says_failed),
        result,
        error,
        ..base(kind, fields, "session_id")
    })
}

/// Copilot CLI does not name the event, so the fields tell.
fn copilot(fields: &Map<String, Value>) -> Option<Wire<'_>> {
    let result = fields.get("toolResult");
    let has = |key: &str| fields.contains_key(key);
    let kind = if result.is_some() || (has("toolName") && has("error")) {
        Kind::PostTool
    } else if has("toolName") {
        Kind::PreTool
    } else if has("prompt") {
        Kind::Prompt
    } else if has("trigger") {
        Kind::PreCompact
    } else if has("source") {
        Kind::SessionStart
    } else {
        return None;
    };
    // Some versions send the arguments as a JSON string.
    let input = match fields.get("toolArgs") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone())),
        other => other.cloned().unwrap_or_default(),
    };
    let error = (kind == Kind::PostTool && result.is_none()).then(|| error_text(fields.get("error")));
    Some(Wire {
        call_id: text(fields, "toolCallId"),
        agent_id: text(fields, "agentId"),
        agent_type: text(fields, "agentType"),
        tool: text(fields, "toolName").unwrap_or_default(),
        input,
        failed: error.is_some() || result.is_some_and(says_failed),
        result,
        error,
        ..base(kind, fields, "sessionId")
    })
}

fn pi(fields: &Map<String, Value>) -> Option<Wire<'_>> {
    let payload = fields.get("payload")?.as_object()?;
    let kind = match text(fields, "name")? {
        "session_start" => Kind::SessionStart,
        "before_agent_start" => Kind::Prompt,
        "tool_call" => Kind::PreTool,
        "tool_result" => Kind::PostTool,
        "session_compact" => Kind::PreCompact,
        _ => return None,
    };
    if text(payload, "messageType") == Some("custom") {
        return None;
    }
    Some(Wire {
        call_id: text(payload, "toolCallId"),
        source: text(payload, "reason").unwrap_or_default(),
        prompt: text(payload, "prompt").unwrap_or_default().to_owned(),
        tool: text(payload, "toolName").unwrap_or_default(),
        input: payload.get("input").cloned().unwrap_or_default(),
        result: fields.get("payload"),
        failed: payload.get("isError") == Some(&Value::Bool(true)),
        ..base(kind, fields, "session")
    })
}

fn opencode(fields: &Map<String, Value>) -> Option<Wire<'_>> {
    let payload = fields.get("payload")?.as_object()?;
    let name = text(fields, "name")?;
    let kind = match name {
        "chat.message" | "prompt" => Kind::Prompt,
        "tool.execute.before" | "execute.before" => Kind::PreTool,
        "tool.execute.after" | "execute.after" => Kind::PostTool,
        "experimental.session.compacting" | "compaction" => Kind::Compacting,
        "session.created" => Kind::SessionStart,
        _ => return None,
    };
    let part = |key: &str| payload.get(key).and_then(Value::as_object);
    let wire = base(kind, fields, "session");
    // Version 1 passes two arguments, version 2 one event object.
    let first_version = !matches!(name, "prompt" | "execute.before" | "execute.after" | "compaction");
    if let Some(input) = part("input").filter(|_| first_version) {
        let output = part("output");
        let args = input.get("args").or_else(|| output?.get("args"));
        return Some(Wire {
            call_id: text(input, "callID"),
            prompt: output
                .and_then(|o| o.get("parts"))
                .map(typed_text)
                .unwrap_or_default(),
            tool: text(input, "tool").unwrap_or_default(),
            input: args.cloned().unwrap_or_default(),
            result: payload.get("output").filter(|_| kind == Kind::PostTool),
            ..wire
        });
    }
    let error = (kind == Kind::PostTool && text(payload, "status") == Some("error"))
        .then(|| error_text(payload.get("error")));
    Some(Wire {
        call_id: text(payload, "id"),
        prompt: part("prompt")
            .and_then(|p| text(p, "text"))
            .unwrap_or_default()
            .to_owned(),
        tool: text(payload, "tool").unwrap_or_default(),
        input: payload.get("input").cloned().unwrap_or_default(),
        result: payload.get("result"),
        failed: error.is_some(),
        error,
        ..wire
    })
}

/// Text that the user typed, without parts that plugins added.
fn typed_text(parts: &Value) -> String {
    let typed = parts.as_array().into_iter().flatten().filter_map(|part| {
        let part = part.as_object()?;
        (part.get("synthetic") != Some(&Value::Bool(true))).then(|| text(part, "text"))?
    });
    typed.collect::<Vec<_>>().join("\n")
}

fn error_text(error: Option<&Value>) -> String {
    match error {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(o)) => {
            text(o, "message").map_or_else(|| Value::from(o.clone()).to_string(), str::to_owned)
        }
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    }
}

fn says_failed(result: &Value) -> bool {
    let is_true = |key: &str| result.get(key) == Some(&Value::Bool(true));
    let kind = result.get("resultType").or_else(|| result.get("result_type"));
    is_true("isError")
        || is_true("is_error")
        || result.get("success") == Some(&Value::Bool(false))
        || result.get("error").is_some_and(|e| !e.is_null())
        || matches!(
            kind.and_then(Value::as_str),
            Some("failure" | "error" | "denied" | "rejected" | "timeout")
        )
}
