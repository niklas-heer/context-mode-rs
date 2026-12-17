//! HK-8: how a subagent can get stored output back.

use std::fs;
use std::path::Path;

use cm_core::AgentId::{self, ClaudeCode, Codex, CopilotCli, Qwen};
use cm_core::event::Route;
use serde_json::{Value, json};

use crate::{adapter, decode, env, merge, snake};

fn event(agent: AgentId, home: &Path, app: &Path, kind: &str, tool: &str) -> Option<Route> {
    let raw = if agent == CopilotCli {
        json!({"sessionId": "s", "cwd": app, "agentId": "a-1", "agentType": kind, "toolName": tool, "toolArgs": {"path": "/a"}})
    } else {
        let mut raw = snake(
            "PreToolUse",
            json!({"tool_name": tool, "tool_input": {"file_path": "/a"}}),
        );
        merge(
            &mut raw,
            json!({"cwd": app, "agent_id": "a-1", "agent_type": kind}),
        );
        raw
    };
    let event = adapter(agent).decode(&raw, &env(home)).unwrap().unwrap();
    event.subagent.map(|s| s.route)
}

#[test]
fn only_an_agent_id_makes_a_subagent() {
    let with = |more: Value| {
        let mut raw = snake("PreToolUse", json!({"tool_name": "Bash", "tool_input": {}}));
        merge(&mut raw, more);
        decode(ClaudeCode, &raw).subagent
    };
    assert_eq!(with(json!({"agent_type": "reviewer"})), None);
    let subagent = with(json!({"agent_type": "general-purpose", "agent_id": "a-1"})).unwrap();
    assert_eq!(
        (subagent.id.as_str(), subagent.kind.as_deref()),
        ("a-1", Some("general-purpose"))
    );
    assert_eq!(subagent.route, Route::Tools);
}

#[test]
fn the_route_follows_the_tool_list_of_the_definition() {
    let t = tempfile::tempdir().unwrap();
    let (home, app) = (t.path().join("home"), t.path().join("app"));
    let agents = app.join(".claude/agents/team");
    fs::create_dir_all(&agents).unwrap();
    fs::create_dir_all(home.join(".claude/agents")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    for (name, lists, route) in [
        ("inherits", "", Route::Tools),
        ("server", "tools: Read, mcp__context-mode-rs", Route::Tools),
        (
            "search",
            "tools: [Read, mcp__context-mode-rs__ctx_search]",
            Route::Tools,
        ),
        (
            "only-index",
            "tools: Read, mcp__context-mode-rs__ctx_index",
            Route::Read,
        ),
        ("shell", "tools:\n  - Bash(git *)\n  - Read", Route::Shell),
        ("read", "tools: Read, Grep", Route::Read),
        ("none", "tools: Grep", Route::None),
        (
            "removed",
            "disallowedTools: mcp__context-mode-rs, Bash",
            Route::Read,
        ),
    ] {
        let text = format!("---\nname: {name}\ndescription: x\n{lists}\n---\nYou review.\n");
        fs::write(agents.join(format!("file-{name}.md")), text).unwrap();
        // The definition is found from a subdirectory too, and it wins over the evidence of the call.
        assert_eq!(
            event(ClaudeCode, &home, &app.join("src"), name, "Bash"),
            Some(route),
            "{name}"
        );
    }
    // The project's definition wins over the user's.
    fs::write(
        home.join(".claude/agents/read.md"),
        "---\nname: read\ntools: Bash\n---\n",
    )
    .unwrap();
    fs::write(
        home.join(".claude/agents/mine.md"),
        "---\nname: mine\ntools: Bash\n---\n",
    )
    .unwrap();
    assert_eq!(event(ClaudeCode, &home, &app, "read", "Bash"), Some(Route::Read));
    assert_eq!(event(ClaudeCode, &home, &app, "mine", "Read"), Some(Route::Shell));
}

/// An unknown type never gets a route that it may not have.
#[test]
fn without_a_definition_the_call_is_the_evidence() {
    let t = tempfile::tempdir().unwrap();
    let (home, app) = (t.path().join("home"), t.path().join("app"));
    for (tool, route) in [
        ("Bash", Route::Shell),
        ("Read", Route::Read),
        ("Grep", Route::None),
        ("mcp__context-mode-rs__ctx_search", Route::Tools),
    ] {
        assert_eq!(
            event(ClaudeCode, &home, &app, "plugin:thing", tool),
            Some(route),
            "{tool}"
        );
    }
}

#[test]
fn other_agents_have_their_own_definitions() {
    let t = tempfile::tempdir().unwrap();
    let (home, app) = (t.path().join("home"), t.path().join("app"));
    for (file, text) in [
        (".qwen/agents/r.md", "---\nname: r\ntools:\n  - read_file\n---\n"),
        (
            ".github/agents/r.agent.md",
            "---\ntools: [\"read\", \"context-mode-rs/ctx_search\"]\n---\n",
        ),
        (".github/agents/x.agent.md", "---\ntools: [\"execute\"]\n---\n"),
        (".codex/agents/r.toml", "name = \"r\"\n"),
    ] {
        let path = app.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    assert_eq!(
        event(Qwen, &home, &app, "r", "run_shell_command"),
        Some(Route::Read)
    );
    assert_eq!(event(CopilotCli, &home, &app, "r", "view"), Some(Route::Tools));
    assert_eq!(event(CopilotCli, &home, &app, "x", "view"), Some(Route::Shell));
    assert_eq!(
        event(CopilotCli, &home, &app, "../agents/x", "view"),
        Some(Route::Read)
    );
    assert_eq!(event(Codex, &home, &app, "r", "Bash"), Some(Route::Tools));
    assert_eq!(event(Codex, &home, &app, "other", "Bash"), Some(Route::Shell));
}
