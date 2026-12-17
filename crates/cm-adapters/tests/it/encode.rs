use cm_core::AgentId::{
    self, ClaudeCode, Codex, CopilotCli, Gemini, Kiro, Omp, OpenCode, Pi, Qwen, VsCode, ZCode,
};
use cm_core::event::{HookEffects, HostReply, Verdict};
use serde_json::{Value, json};

use crate::{adapter, decode, shim, snake};

fn reply(agent: AgentId, raw: &Value, verdict: Verdict, inject: Option<&str>) -> HostReply {
    let effects = HookEffects {
        verdict,
        inject: inject.map(str::to_owned),
    };
    adapter(agent).encode(&decode(agent, raw), &effects)
}

/// The reply as JSON. An empty one is `null`.
fn golden(agent: AgentId, raw: &Value, verdict: Verdict, inject: Option<&str>) -> Value {
    let reply = reply(agent, raw, verdict, inject);
    assert_eq!((reply.exit, reply.stderr.as_str()), (0, ""), "{agent}");
    if reply.stdout.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(&reply.stdout).unwrap()
}

fn deny() -> Verdict {
    Verdict::Deny {
        reason: "no".to_owned(),
    }
}

fn ask() -> Verdict {
    Verdict::Ask {
        reason: "sure?".to_owned(),
    }
}

fn replace() -> Verdict {
    Verdict::Replace {
        text: "short".to_owned(),
    }
}

fn pre(agent: AgentId) -> Value {
    match agent {
        CopilotCli => {
            json!({"sessionId": "s", "cwd": "/w", "toolName": "bash", "toolArgs": {"command": "x"}})
        }
        Gemini => snake(
            "BeforeTool",
            json!({"tool_name": "run_shell_command", "tool_input": {"command": "x"}}),
        ),
        Pi | Omp => shim(
            "tool_call",
            json!({"toolName": "bash", "input": {"command": "x"}}),
        ),
        OpenCode => shim(
            "execute.before",
            json!({"tool": "bash", "input": {"command": "x"}}),
        ),
        _ => snake(
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": "x"}}),
        ),
    }
}

fn prompt(agent: AgentId) -> Value {
    match agent {
        CopilotCli => json!({"sessionId": "s", "cwd": "/w", "prompt": "x"}),
        Gemini => snake("BeforeAgent", json!({"prompt": "x"})),
        Pi | Omp => shim("before_agent_start", json!({"prompt": "x"})),
        OpenCode => shim("prompt", json!({"prompt": {"text": "x"}})),
        _ => snake("UserPromptSubmit", json!({"prompt": "x"})),
    }
}

#[test]
fn a_denial_and_a_question_in_each_native_form() {
    let nested = |decision: &str, reason: &str| {
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": decision,
            "permissionDecisionReason": reason}})
    };
    let shim = |reason: &str| json!({"verdict": "deny", "reason": reason});
    // Agents that cannot ask deny with the same reason.
    for (agent, denied, asked) in [
        (ClaudeCode, nested("deny", "no"), nested("ask", "sure?")),
        (Codex, nested("deny", "no"), nested("deny", "sure?")),
        (
            Gemini,
            json!({"decision": "deny", "reason": "no"}),
            json!({"decision": "deny", "reason": "sure?"}),
        ),
        (Qwen, nested("deny", "no"), nested("ask", "sure?")),
        (
            CopilotCli,
            json!({"permissionDecision": "deny", "permissionDecisionReason": "no"}),
            json!({"permissionDecision": "deny", "permissionDecisionReason": "sure?"}),
        ),
        (VsCode, nested("deny", "no"), nested("ask", "sure?")),
        (ZCode, nested("deny", "no"), nested("deny", "sure?")),
        (Pi, shim("no"), shim("sure?")),
        (Omp, shim("no"), shim("sure?")),
        (OpenCode, shim("no"), shim("sure?")),
    ] {
        assert_eq!(golden(agent, &pre(agent), deny(), None), denied, "{agent}");
        assert_eq!(golden(agent, &pre(agent), ask(), None), asked, "{agent}");
    }
    let kiro = reply(Kiro, &pre(Kiro), deny(), None);
    assert_eq!(
        (kiro.exit, kiro.stdout.as_str(), kiro.stderr.as_str()),
        (2, "", "no\n")
    );
}

/// HK-1, AG-3c: the neutral reply is empty, also for the prompt hook of Kiro.
#[test]
fn nothing_to_say_is_an_empty_reply() {
    for agent in AgentId::ALL {
        for raw in [pre(agent), prompt(agent)] {
            let neutral = adapter(agent).encode(&decode(agent, &raw), &HookEffects::default());
            if adapter(agent).profile().in_process {
                assert_eq!(neutral.stdout, r#"{"verdict":"continue"}"#, "{agent}");
            } else {
                assert_eq!(neutral, HostReply::default(), "{agent}");
            }
        }
    }
}

#[test]
fn a_rewrite_reaches_only_agents_that_use_it() {
    let rewrite = || Verdict::Rewrite {
        input: json!({"command": "y"}),
    };
    let codex = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow",
        "updatedInput": {"command": "y"}}});
    assert_eq!(golden(Codex, &pre(Codex), rewrite(), None), codex);
    let opencode = json!({"verdict": "rewrite", "input": {"command": "y"}});
    assert_eq!(golden(OpenCode, &pre(OpenCode), rewrite(), None), opencode);
    assert_eq!(golden(ClaudeCode, &pre(ClaudeCode), rewrite(), None), Value::Null);
}

/// CS-7, CS-8: text for the model at the place of each agent.
#[test]
fn text_is_injected_where_the_agent_takes_it() {
    let nested =
        |event: &str| json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": "state"}});
    let shim = json!({"verdict": "continue", "inject": "state"});
    for (agent, expected) in [
        (ClaudeCode, nested("UserPromptSubmit")),
        (Codex, nested("UserPromptSubmit")),
        (Gemini, nested("BeforeAgent")),
        (Qwen, nested("UserPromptSubmit")),
        (CopilotCli, json!({"additionalContext": "state"})),
        (VsCode, nested("UserPromptSubmit")),
        (ZCode, nested("UserPromptSubmit")),
        (Pi, shim.clone()),
        (Omp, shim.clone()),
        (OpenCode, shim),
    ] {
        assert_eq!(
            golden(agent, &prompt(agent), Verdict::Continue, Some("state")),
            expected,
            "{agent}"
        );
    }
    assert_eq!(
        reply(Kiro, &prompt(Kiro), Verdict::Continue, Some("state")).stdout,
        "state"
    );
    let start = snake("SessionStart", json!({"source": "compact"}));
    assert_eq!(
        golden(ClaudeCode, &start, Verdict::Continue, Some("state")),
        nested("SessionStart")
    );
    // Claude Code would take it as instructions for the summary.
    let compact = snake("PreCompact", json!({}));
    assert_eq!(
        golden(ClaudeCode, &compact, Verdict::Continue, Some("state")),
        Value::Null
    );
}

/// AG-3c: a replacement keeps the shape and the other fields.
#[test]
fn claude_code_gets_its_own_result_shapes_back() {
    let bash = json!({"stdout": "long", "stderr": "warn", "interrupted": false, "isImage": false});
    let read = json!({"type": "text", "file": {"filePath": "/a", "content": "long", "numLines": 9, "startLine": 1, "totalLines": 9}});
    let blocks = json!([{"type": "text", "text": "long"}, {"type": "text", "text": "more"}]);
    for (tool, response, expected) in [
        (
            "Bash",
            bash,
            json!({"stdout": "short", "stderr": "", "interrupted": false, "isImage": false}),
        ),
        (
            "Read",
            read,
            json!({"type": "text", "file": {"filePath": "/a", "content": "short", "numLines": 9, "startLine": 1, "totalLines": 9}}),
        ),
        (
            "Grep",
            json!({"mode": "content", "filenames": [], "content": "long"}),
            json!({"mode": "content", "filenames": [], "content": "short"}),
        ),
        (
            "mcp__x__y",
            blocks.clone(),
            json!([{"type": "text", "text": "short"}]),
        ),
        (
            "mcp__x__y",
            json!({"content": blocks, "isError": false}),
            json!([{"type": "text", "text": "short"}]),
        ),
        ("mcp__x__y", json!("long"), json!("short")),
    ] {
        let raw = snake(
            "PostToolUse",
            json!({"tool_name": tool, "tool_input": {}, "tool_response": response}),
        );
        let reply = golden(ClaudeCode, &raw, replace(), None);
        let expected =
            json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "updatedToolOutput": expected}});
        assert_eq!(reply, expected, "{tool}");
    }
}

#[test]
fn other_agents_replace_in_their_own_way_or_not_at_all() {
    let after = |tool: &str, response: Value| {
        snake(
            "PostToolUse",
            json!({"tool_name": tool, "tool_input": {}, "tool_response": response}),
        )
    };
    let mcp = json!({"content": [{"type": "text", "text": "long"}], "isError": false});
    let codex = json!({"continue": false, "stopReason": "The full result is stored", "reason": "short"});
    assert_eq!(golden(Codex, &after("mcp__x__y", mcp), replace(), None), codex);
    assert_eq!(
        golden(Codex, &after("Bash", json!("long")), replace(), None),
        Value::Null
    );
    assert_eq!(
        golden(
            Qwen,
            &after("run_shell_command", json!({"llmContent": "long"})),
            replace(),
            None
        ),
        Value::Null
    );
    assert_eq!(
        golden(VsCode, &after("read_file", json!("long")), replace(), None),
        Value::Null
    );

    let gemini = snake(
        "AfterTool",
        json!({"tool_name": "read_file", "tool_input": {}, "tool_response": {"llmContent": "long"}}),
    );
    assert_eq!(
        golden(Gemini, &gemini, replace(), None),
        json!({"decision": "deny", "reason": "short"})
    );

    let copilot = json!({"sessionId": "s", "cwd": "/w", "toolName": "bash", "toolArgs": {},
        "toolResult": {"resultType": "success", "textResultForLlm": "long", "sessionLog": "kept"}});
    let expected = json!({"modifiedResult": {"resultType": "success", "textResultForLlm": "short", "sessionLog": "kept"}});
    assert_eq!(golden(CopilotCli, &copilot, replace(), None), expected);

    let pi = shim(
        "tool_result",
        json!({"toolName": "bash", "input": {}, "content": [{"type": "text", "text": "long"}], "isError": false}),
    );
    assert_eq!(
        golden(Pi, &pi, replace(), None),
        json!({"verdict": "replace", "text": "short"})
    );
}

/// HK-6: a failed or mixed result is never replaced, whatever the pipeline asks.
#[test]
fn errors_and_images_stay_whole() {
    let failed = snake(
        "PostToolUseFailure",
        json!({"tool_name": "Bash", "tool_input": {}, "error": "Exit code 1\nx"}),
    );
    let image = snake(
        "PostToolUse",
        json!({"tool_name": "Read", "tool_input": {}, "tool_response": {"type": "image", "file": {}}}),
    );
    assert_eq!(golden(ClaudeCode, &failed, replace(), None), Value::Null);
    assert_eq!(golden(ClaudeCode, &image, replace(), None), Value::Null);
    // The event name in the reply must be the one of the event.
    let reply = golden(ClaudeCode, &failed, Verdict::Continue, Some("note"));
    assert_eq!(reply["hookSpecificOutput"]["hookEventName"], "PostToolUseFailure");
}
