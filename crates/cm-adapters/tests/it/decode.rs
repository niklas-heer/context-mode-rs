use std::path::Path;

use cm_core::AgentId::{ClaudeCode, Codex, CopilotCli, Gemini, Kiro, Omp, OpenCode, Pi, Qwen, VsCode, ZCode};
use cm_core::event::{Payload, StartSource, ToolKind};
use serde_json::{Value, json};

use crate::{adapter, call, decode, env, ignored, result, shim, snake};

fn shell(command: &str) -> ToolKind {
    ToolKind::Shell {
        command: command.to_owned(),
        description: None,
    }
}

fn read(path: &str, bounded: bool) -> ToolKind {
    ToolKind::Read {
        path: path.to_owned(),
        bounded,
    }
}

/// AG-1: the same shell call before it runs, in the format of each agent.
#[test]
fn a_shell_call_decodes_the_same_for_every_agent() {
    let claude_like = |tool: &str| {
        snake(
            "PreToolUse",
            json!({"tool_name": tool, "tool_input": {"command": "make"}, "tool_use_id": "t-1"}),
        )
    };
    let gemini = snake(
        "BeforeTool",
        json!({"tool_name": "run_shell_command", "tool_input": {"command": "make"}}),
    );
    let copilot = json!({"sessionId": "s-1", "timestamp": 1_765_900_000_000_i64, "cwd": "/work/app",
        "toolName": "bash", "toolArgs": {"command": "make"}});
    let mut vscode = claude_like("run_in_terminal");
    vscode["timestamp"] = "2026-12-17T10:00:00Z".into();
    let pi = shim(
        "tool_call",
        json!({"toolName": "bash", "toolCallId": "t-1", "input": {"command": "make"}}),
    );
    let opencode_1 = shim(
        "tool.execute.before",
        json!({"input": {"tool": "bash", "sessionID": "s-1", "callID": "t-1"}, "output": {"args": {"command": "make"}}}),
    );
    let opencode_2 = shim(
        "execute.before",
        json!({"tool": "shell", "sessionID": "s-1", "id": "t-1", "input": {"command": "make"}}),
    );
    for (agent, raw, has_id) in [
        (ClaudeCode, claude_like("Bash"), true),
        (Codex, claude_like("Bash"), true),
        (Gemini, gemini, false),
        (Qwen, claude_like("run_shell_command"), true),
        (CopilotCli, copilot, false),
        (VsCode, vscode, true),
        (Kiro, claude_like("execute_bash"), true),
        (ZCode, claude_like("Bash"), true),
        (Pi, pi.clone(), true),
        (Omp, pi, true),
        (OpenCode, opencode_1, true),
        (OpenCode, opencode_2, true),
    ] {
        let event = decode(agent, &raw);
        assert!(matches!(event.payload, Payload::PreTool { .. }), "{agent}");
        assert_eq!(event.session.as_str(), "s-1", "{agent}");
        assert_eq!(event.cwd, Path::new("/work/app"), "{agent}");
        assert_eq!(event.call_id.as_deref(), has_id.then_some("t-1"), "{agent}");
        assert_eq!(event.subagent, None, "{agent}");
        assert_eq!(call(&event).kind, shell("make"), "{agent}");
        assert_eq!(call(&event).input, json!({"command": "make"}), "{agent}");
    }
}

#[test]
fn prompts_session_starts_and_compactions_decode() {
    let prompt = json!({"prompt": "fix it"});
    let copilot = |more: Value| {
        let mut raw = json!({"sessionId": "s-1", "cwd": "/work/app"});
        crate::merge(&mut raw, more);
        raw
    };
    let typed =
        json!([{"type": "text", "text": "fix it"}, {"type": "text", "text": "added", "synthetic": true}]);
    for (agent, raw) in [
        (ClaudeCode, snake("UserPromptSubmit", prompt.clone())),
        (Codex, snake("UserPromptSubmit", prompt.clone())),
        (Gemini, snake("BeforeAgent", prompt.clone())),
        (CopilotCli, copilot(prompt.clone())),
        (Kiro, snake("userPromptSubmit", prompt)),
        (
            Pi,
            shim(
                "before_agent_start",
                json!({"messageType": "user", "prompt": "fix it"}),
            ),
        ),
        (Omp, shim("before_agent_start", json!({"prompt": "fix it"}))),
        (
            OpenCode,
            shim(
                "chat.message",
                json!({"input": {"sessionID": "s-1"}, "output": {"parts": typed}}),
            ),
        ),
        (OpenCode, shim("prompt", json!({"prompt": {"text": "fix it"}}))),
    ] {
        let text = "fix it".to_owned();
        assert_eq!(decode(agent, &raw).payload, Payload::Prompt { text }, "{agent}");
    }
    for (agent, raw, source) in [
        (
            ClaudeCode,
            snake("SessionStart", json!({"source": "compact"})),
            StartSource::Compact,
        ),
        (
            ClaudeCode,
            snake("SessionStart", json!({"source": "fork"})),
            StartSource::Resume,
        ),
        (
            Codex,
            snake("SessionStart", json!({"source": "clear"})),
            StartSource::Clear,
        ),
        (
            CopilotCli,
            copilot(json!({"source": "new", "initialPrompt": "x"})),
            StartSource::Startup,
        ),
        (Kiro, snake("agentSpawn", json!({})), StartSource::Startup),
        (
            Pi,
            shim("session_start", json!({"reason": "reload"})),
            StartSource::Resume,
        ),
        // CS-7: the compaction event of OpenCode carries the state block itself.
        (
            OpenCode,
            shim(
                "experimental.session.compacting",
                json!({"input": {"sessionID": "s-1"}}),
            ),
            StartSource::Compact,
        ),
        (
            OpenCode,
            shim("compaction", json!({"sessionID": "s-1"})),
            StartSource::Compact,
        ),
    ] {
        assert_eq!(
            decode(agent, &raw).payload,
            Payload::SessionStart { source },
            "{agent}"
        );
    }
    for (agent, raw) in [
        (ClaudeCode, snake("PreCompact", json!({"trigger": "auto"}))),
        (Gemini, snake("PreCompress", json!({"trigger": "auto"}))),
        (
            CopilotCli,
            copilot(json!({"trigger": "auto", "transcriptPath": "/x"})),
        ),
        (Pi, shim("session_compact", json!({"reason": "manual"}))),
        (Omp, shim("session_compact", json!({}))),
    ] {
        assert_eq!(decode(agent, &raw).payload, Payload::PreCompact, "{agent}");
    }
}

/// AG-3c: Codex `Stop` and every event we do not handle.
#[test]
fn other_events_are_ignored() {
    assert!(ignored(Codex, &snake("Stop", json!({"stop_hook_active": false}))));
    assert!(ignored(ClaudeCode, &snake("Notification", json!({}))));
    assert!(ignored(
        CopilotCli,
        &json!({"sessionId": "s-1", "cwd": "/w", "reason": "complete"})
    ));
    assert!(ignored(Pi, &shim("turn_end", json!({}))));
    assert!(ignored(
        Pi,
        &shim("before_agent_start", json!({"messageType": "custom"}))
    ));
    assert!(ignored(ClaudeCode, &json!([1, 2])));
}

/// SQ-3: the project source is the event's `cwd`, and a missing one is reported.
#[test]
fn an_event_without_a_directory_is_an_error() {
    let raw = json!({"session_id": "s", "hook_event_name": "PreToolUse", "tool_name": "Bash"});
    let error = adapter(ClaudeCode)
        .decode(&raw, &env(Path::new("/x")))
        .unwrap_err();
    assert!(
        error.to_string().starts_with("NO_PROJECT: the Claude Code event"),
        "{error}"
    );
}

/// SQ-2, SQ-3: without git, a `cd` into a subdirectory must not lead to a second store.
#[test]
fn a_subdirectory_of_a_project_without_git_keeps_the_project_directory() {
    let t = tempfile::tempdir().unwrap();
    let (app, sub) = (t.path().join("app"), t.path().join("app/sub"));
    std::fs::create_dir_all(&sub).unwrap();
    let mut env = env(t.path());
    env.vars
        .insert("CLAUDE_PROJECT_DIR".to_owned(), app.display().to_string());
    let mut raw = snake("UserPromptSubmit", json!({"prompt": "x"}));
    raw["cwd"] = sub.display().to_string().into();
    let cwd = || adapter(ClaudeCode).decode(&raw, &env).unwrap().unwrap().cwd;
    assert_eq!(cwd(), app);
    // Some sandboxes leave an empty directory behind.
    std::fs::create_dir(app.join(".git")).unwrap();
    assert_eq!(cwd(), app);
    std::fs::create_dir(app.join(".git/objects")).unwrap();
    std::fs::write(app.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(cwd(), sub);
}

#[test]
fn reads_say_whether_they_are_bounded() {
    for (agent, tool, input, expected) in [
        (ClaudeCode, "Read", json!({"file_path": "/a"}), read("/a", false)),
        (
            ClaudeCode,
            "Read",
            json!({"file_path": "/a", "limit": 10}),
            read("/a", true),
        ),
        (
            ClaudeCode,
            "Read",
            json!({"file_path": "/a", "offset": null}),
            read("/a", false),
        ),
        (
            ClaudeCode,
            "Read",
            json!({"file_path": "/a", "pages": "1-2"}),
            read("/a", true),
        ),
        (
            Gemini,
            "read_file",
            json!({"file_path": "a", "start_line": 1}),
            read("a", true),
        ),
        (
            Gemini,
            "read_many_files",
            json!({"include": ["a"]}),
            read("a", false),
        ),
        (
            Gemini,
            "read_many_files",
            json!({"include": ["a", "b"]}),
            ToolKind::Other,
        ),
        (
            Kiro,
            "fs_read",
            json!({"operations": [{"mode": "Line", "path": "/a", "start_line": 5}]}),
            read("/a", true),
        ),
    ] {
        let raw = snake("PreToolUse", json!({"tool_name": tool, "tool_input": input}));
        assert_eq!(call(&decode(agent, &raw)).kind, expected, "{agent} {raw}");
    }
    let view = json!({"sessionId": "s", "cwd": "/w", "toolName": "view", "toolArgs": "{\"path\":\"/a\",\"view_range\":[1,9]}"});
    assert_eq!(call(&decode(CopilotCli, &view)).kind, read("/a", true));
}

#[test]
fn edits_name_every_file() {
    let patch = "*** Begin Patch\n*** Update File: src/a.rs\n*** Move to: src/b.rs\n@@\n-x\n+y\n*** Add File: c.txt\n+*** Add File: not-a-header\n*** Delete File: d e.txt\n*** End Patch\n";
    let all = ["src/a.rs", "src/b.rs", "c.txt", "d e.txt"].as_slice();
    for (agent, tool, input, paths) in [
        (
            ClaudeCode,
            "Edit",
            json!({"file_path": "/a", "old_string": "x"}),
            ["/a"].as_slice(),
        ),
        (
            ClaudeCode,
            "NotebookEdit",
            json!({"notebook_path": "/n.ipynb"}),
            &["/n.ipynb"],
        ),
        (Codex, "apply_patch", json!({"command": patch}), all),
        (
            VsCode,
            "multi_replace_string_in_file",
            json!({"replacements": [{"filePath": "/a"}, {"filePath": "/b"}, {"filePath": "/a"}]}),
            &["/a", "/b"],
        ),
    ] {
        let raw = snake(
            "PostToolUse",
            json!({"tool_name": tool, "tool_input": input, "tool_response": "ok"}),
        );
        let paths = paths.iter().map(|p| (*p).to_owned()).collect();
        assert_eq!(
            call(&decode(agent, &raw)).kind,
            ToolKind::Edit { paths },
            "{agent}"
        );
    }
    let opencode = shim(
        "tool.execute.before",
        json!({"input": {"tool": "apply_patch"}, "output": {"args": {"patchText": patch}}}),
    );
    let paths = all.iter().map(|p| (*p).to_owned()).collect();
    assert_eq!(call(&decode(OpenCode, &opencode)).kind, ToolKind::Edit { paths });
}

#[test]
fn searches_fetches_and_questions_are_recognised() {
    let kind = |agent, tool: &str, input: Value| {
        call(&decode(
            agent,
            &snake("PreToolUse", json!({"tool_name": tool, "tool_input": input})),
        ))
        .kind
        .clone()
    };
    let url = || "https://example.com/a".to_owned();
    assert_eq!(
        kind(ClaudeCode, "WebFetch", json!({"url": url(), "prompt": "p"})),
        ToolKind::Fetch { url: url() }
    );
    assert_eq!(
        kind(
            Gemini,
            "web_fetch",
            json!({"prompt": "read (https://example.com/a), then stop"})
        ),
        ToolKind::Fetch { url: url() }
    );
    assert_eq!(
        kind(VsCode, "fetch_webpage", json!({"urls": [url()]})),
        ToolKind::Fetch { url: url() }
    );
    assert_eq!(
        kind(ClaudeCode, "AskUserQuestion", json!({"questions": []})),
        ToolKind::Question
    );
    assert_eq!(kind(ClaudeCode, "Agent", json!({"prompt": "x"})), ToolKind::Other);
    let search = ToolKind::Search {
        pattern: "fn main".to_owned(),
        path: Some("src".to_owned()),
    };
    assert_eq!(
        kind(ClaudeCode, "Grep", json!({"pattern": "fn main", "path": "src"})),
        search
    );
    assert_eq!(
        kind(
            Gemini,
            "grep_search",
            json!({"pattern": "fn main", "dir_path": "src"})
        ),
        search
    );
}

/// HK-2, MC-8: our tools under every prefix, and the tools of the original context-mode as foreign ones.
#[test]
fn our_tools_are_told_from_those_of_other_servers() {
    let own = |tool: &str| ToolKind::Own {
        tool: tool.to_owned(),
    };
    let foreign = |server: &str, tool: &str| ToolKind::ForeignMcp {
        server: server.to_owned(),
        tool: tool.to_owned(),
    };
    for (agent, name, expected) in [
        (ClaudeCode, "mcp__context-mode-rs__ctx_search", own("ctx_search")),
        (
            ClaudeCode,
            "mcp__plugin_context-mode-rs_context-mode-rs__ctx_purge",
            own("ctx_purge"),
        ),
        (
            ClaudeCode,
            "mcp__plugin_context-mode_context-mode__ctx_search",
            foreign("plugin_context-mode_context-mode", "ctx_search"),
        ),
        (
            ClaudeCode,
            "mcp__github__get_issue",
            foreign("github", "get_issue"),
        ),
        (ClaudeCode, "ctx_search", ToolKind::Other),
        (Codex, "mcp__context_mode_rs__ctx_execute", own("ctx_execute")),
        (Gemini, "mcp_context-mode-rs_ctx_execute", own("ctx_execute")),
        (Gemini, "mcp_github_get_issue", foreign("github", "get_issue")),
        (VsCode, "mcp_context-mode-rs_ctx_batch", own("ctx_batch")),
        (Kiro, "@context-mode-rs/ctx_index", own("ctx_index")),
        (Kiro, "mcp_context_mode_rs_ctx_index", own("ctx_index")),
        (Kiro, "@git/status", foreign("git", "status")),
    ] {
        let raw = snake("PreToolUse", json!({"tool_name": name, "tool_input": {}}));
        assert_eq!(call(&decode(agent, &raw)).kind, expected, "{agent} {name}");
    }
    let copilot = |tool: &str| {
        let raw = json!({"sessionId": "s", "cwd": "/w", "toolName": tool, "toolArgs": {}});
        call(&decode(CopilotCli, &raw)).kind.clone()
    };
    assert_eq!(copilot("context-mode-rs-ctx_search"), own("ctx_search"));
    assert_eq!(
        copilot("github-mcp-get_issue"),
        foreign("github-mcp", "get_issue")
    );
    assert_eq!(copilot("task"), ToolKind::Other);
    let pi = shim("tool_call", json!({"toolName": "ctx_search", "input": {}}));
    assert_eq!(call(&decode(Pi, &pi)).kind, own("ctx_search"));
}

/// The name in the agent table must be one that decodes back to our tool.
#[test]
fn the_advertised_tool_name_decodes_to_our_tool() {
    for agent in cm_core::AgentId::ALL {
        let name = adapter(agent).profile().tool_name("ctx_execute");
        assert_eq!(adapter(agent).profile().id, agent);
        let raw = match agent {
            CopilotCli => json!({"sessionId": "s", "cwd": "/w", "toolName": name, "toolArgs": {}}),
            Pi | Omp => shim("tool_call", json!({"toolName": name, "input": {}})),
            OpenCode => shim("execute.before", json!({"tool": name, "input": {}})),
            _ => snake("PreToolUse", json!({"tool_name": name, "tool_input": {}})),
        };
        let tool = "ctx_execute".to_owned();
        assert_eq!(call(&decode(agent, &raw)).kind, ToolKind::Own { tool }, "{agent}");
    }
}

#[test]
fn result_text_is_found_in_every_native_shape() {
    let blocks = json!([{"type": "text", "text": "one"}, {"type": "text", "text": "two"}]);
    for (agent, tool, response, text) in [
        (
            ClaudeCode,
            "Bash",
            json!({"stdout": "out", "stderr": "", "interrupted": false, "isImage": false}),
            "out",
        ),
        (
            ClaudeCode,
            "Read",
            json!({"type": "text", "file": {"filePath": "/a", "content": "body", "numLines": 1}}),
            "body",
        ),
        (
            ClaudeCode,
            "Grep",
            json!({"mode": "content", "filenames": [], "content": "a:1"}),
            "a:1",
        ),
        (
            ClaudeCode,
            "Glob",
            json!({"filenames": ["a", "b"], "numFiles": 2}),
            "a\nb",
        ),
        (
            ClaudeCode,
            "WebFetch",
            json!({"code": 200, "result": "page", "url": "u"}),
            "page",
        ),
        (ClaudeCode, "mcp__x__y", blocks.clone(), "one\ntwo"),
        (Codex, "Bash", json!("out"), "out"),
        (
            Codex,
            "mcp__x__y",
            json!({"content": blocks, "isError": false}),
            "one\ntwo",
        ),
        (
            Gemini,
            "read_file",
            json!({"llmContent": [{"text": "body"}], "returnDisplay": "shown"}),
            "body",
        ),
        (
            Qwen,
            "read_file",
            json!({"llmContent": "body", "returnDisplay": "shown"}),
            "body",
        ),
        (VsCode, "read_file", json!("body"), "body"),
    ] {
        let raw = snake(
            "PostToolUse",
            json!({"tool_name": tool, "tool_input": {}, "tool_response": response}),
        );
        let event = decode(agent, &raw);
        let result = result(&event);
        assert_eq!(result.text, text, "{agent} {tool}");
        assert!(result.text_only && !result.is_error, "{agent} {tool}");
        assert_eq!(result.raw, response, "{agent} {tool}");
    }
}

/// HK-6: results that text cannot stand for.
#[test]
fn images_and_unknown_shapes_are_not_text_only() {
    for response in [
        json!({"type": "image", "file": {"base64": "…", "type": "image/png"}}),
        json!([{"type": "text", "text": "a"}, {"type": "image", "data": ""}]),
        json!({"stdout": "", "isImage": true}),
        json!({"filePath": "/a", "structuredPatch": []}),
    ] {
        let raw = snake(
            "PostToolUse",
            json!({"tool_name": "X", "tool_input": {}, "tool_response": response}),
        );
        assert!(!result(&decode(ClaudeCode, &raw)).text_only, "{response}");
    }
}

/// HK-10, AG-3b: failures and exit codes.
#[test]
fn failed_tools_keep_their_text_and_exit_code() {
    let bash = |more: Value| {
        let mut raw = json!({"tool_name": "Bash", "tool_input": {"command": "make"}});
        crate::merge(&mut raw, more);
        raw
    };
    let failed = snake(
        "PostToolUseFailure",
        bash(json!({"error": "Exit code 2\nno rule", "is_interrupt": false})),
    );
    for agent in [ClaudeCode, ZCode] {
        let event = decode(agent, &failed);
        let result = result(&event);
        assert!(result.is_error, "{agent}");
        assert_eq!(result.exit_code, Some(2), "{agent}");
        assert_eq!(result.text, "Exit code 2\nno rule", "{agent}");
    }
    // Output that only talks about an exit code, from an agent that marks failures.
    let talk = snake(
        "PostToolUse",
        bash(json!({"tool_response": {"stdout": "exit code 7", "stderr": ""}})),
    );
    assert_eq!(result(&decode(ClaudeCode, &talk)).exit_code, Some(0));

    let gemini = snake(
        "AfterTool",
        json!({"tool_name": "run_shell_command", "tool_input": {"command": "make"},
        "tool_response": {"llmContent": "Output: no rule\nExit Code: 2\nProcess Group PGID: 1", "returnDisplay": ""}}),
    );
    let copilot = json!({"sessionId": "s", "cwd": "/w", "toolName": "bash", "toolArgs": {"command": "make"},
        "toolResult": {"resultType": "success", "textResultForLlm": "no rule\n<exited with exit code 2>"}});
    let pi = shim(
        "tool_result",
        json!({"toolName": "bash", "input": {"command": "make"},
        "content": [{"type": "text", "text": "no rule\n\nCommand exited with code 2"}], "isError": true}),
    );
    let opencode = shim(
        "tool.execute.after",
        json!({"input": {"tool": "bash", "args": {"command": "make"}},
        "output": {"title": "make", "output": "no rule", "metadata": {"exit": 2}}}),
    );
    for (agent, raw) in [
        (Gemini, gemini),
        (CopilotCli, copilot),
        (Pi, pi),
        (OpenCode, opencode),
    ] {
        let event = decode(agent, &raw);
        assert!(result(&event).is_error, "{agent}");
        assert_eq!(result(&event).exit_code, Some(2), "{agent}");
        assert!(result(&event).text.contains("no rule"), "{agent}");
    }
    let copilot = json!({"sessionId": "s", "cwd": "/w", "toolName": "view", "toolArgs": {}, "error": {"message": "no file"}});
    assert_eq!(result(&decode(CopilotCli, &copilot)).text, "no file");
    let opencode = shim(
        "execute.after",
        json!({"tool": "read", "input": {}, "status": "error", "error": {"message": "no file"}}),
    );
    assert!(result(&decode(OpenCode, &opencode)).is_error);
}

/// Section 10: one hook file serves Copilot CLI and VS Code.
#[test]
fn copilot_and_vscode_events_find_their_own_adapter() {
    let vscode = snake(
        "PreToolUse",
        json!({"timestamp": "2026-12-17T10:00:00Z", "tool_name": "run_in_terminal",
        "tool_input": {"command": "make"}}),
    );
    let copilot = json!({"sessionId": "s", "timestamp": 1, "cwd": "/w", "toolName": "bash", "toolArgs": {}});
    let sender = |agent, raw: &Value| adapter(agent).for_event(raw).map(|a| a.profile().id);
    assert_eq!(sender(CopilotCli, &vscode), Some(VsCode));
    assert_eq!(sender(CopilotCli, &copilot), None);
    assert_eq!(sender(VsCode, &copilot), Some(CopilotCli));
    assert_eq!(sender(VsCode, &vscode), None);
    assert_eq!(sender(ClaudeCode, &vscode), None);
}
