//! Journal rows (HK-10, HK-10b). The payloads follow the public documentation of each agent.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use cm_core::agent::{AgentId, AgentProfile, Capabilities, CompactionDelivery, ReplaceScope};
use cm_core::context::SessionId;
use cm_core::event::{HookEvent, Payload, Route, Subagent, ToolCall, ToolKind, ToolOutcome};
use cm_core::policy::Weights;
use cm_core::store::{Event, EventKind, NewEvent};
use cm_session::{is_agent_prompt, journal_rows, resolving_row, run_row, state_block};
use serde_json::{Value, json};

const AGENT: AgentProfile = AgentProfile {
    id: AgentId::ClaudeCode,
    label: "Claude Code",
    tool_prefix: "mcp__context-mode-rs__",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        deny: true,
        ask: true,
        rewrite: false,
        inject: true,
        compaction: CompactionDelivery::SessionStart,
    },
    shell_tools: &["Bash"],
    read_tools: &["Read"],
    search_tools: &["Grep"],
    fetch_tools: &["WebFetch"],
    edit_tools: &["Edit"],
    question_tools: &["AskUserQuestion"],
    in_process: false,
};

fn hook(payload: Payload) -> HookEvent {
    HookEvent {
        session: SessionId::new("s1"),
        cwd: "/w/app".into(),
        call_id: None,
        subagent: None,
        payload,
    }
}

fn rows(payload: Payload) -> Vec<NewEvent> {
    journal_rows(&AGENT, &hook(payload), None)
}

fn prompt(text: &str) -> Payload {
    Payload::Prompt {
        text: text.to_owned(),
    }
}

fn call(name: &str, kind: ToolKind, input: Value) -> ToolCall {
    ToolCall {
        host_name: name.to_owned(),
        kind,
        input,
    }
}

fn outcome(text: &str) -> ToolOutcome {
    ToolOutcome {
        cut: None,
        text: text.to_owned(),
        text_only: true,
        is_error: false,
        exit_code: None,
        raw: Value::Null,
    }
}

fn after(call: ToolCall, result: ToolOutcome) -> Payload {
    Payload::PostTool { call, result }
}

fn shell(command: &str, exit: Option<i32>, text: &str) -> Payload {
    let kind = ToolKind::Shell {
        command: command.to_owned(),
        description: None,
    };
    let mut result = outcome(text);
    result.exit_code = exit;
    after(call("Bash", kind, json!({"command": command})), result)
}

#[test]
fn hk10_prompt() {
    let got = rows(prompt("  fix the\n login  "));
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].kind, got[0].key.as_str(), got[0].body.as_str()),
        (EventKind::Prompt, "fix the login", "fix the\n login")
    );
    assert_eq!(rows(prompt(" \n ")), []);
}

#[test]
fn hk10_command_with_exit_code() {
    let got = rows(shell(" cargo \n test ", Some(0), "ok"));
    assert_eq!(got.len(), 1);
    let row = &got[0];
    assert_eq!(
        (row.kind, row.key.as_str(), row.body.as_str()),
        (EventKind::Command, "cargo test", "cargo \n test")
    );
    assert_eq!(
        (row.ok, row.exit_code, row.tool.as_deref()),
        (true, Some(0), Some("Bash"))
    );

    let got = rows(shell(
        "cargo test",
        Some(101),
        "Compiling\nerror[E0599]: no method\nmore\nlast",
    ));
    assert!(!got[0].ok);
    assert_eq!(got[0].body, "cargo test\n=> error[E0599]: no method");
    assert_eq!(rows(shell("make", Some(2), "a\n b \n\n"))[0].body, "make\n=> b");
    // A line is kept whole or not at all, so that the redaction still recognizes a secret in it.
    assert_eq!(rows(shell("make", Some(2), &"x".repeat(5_000)))[0].body, "make");
    // `grep` without a match is an answer.
    assert!(rows(shell("grep x y", Some(1), "\n"))[0].ok);
    assert!(!rows(shell("grep x y", Some(1), "grep: y: No such file"))[0].ok);
    assert!(!rows(shell("x", Some(2), ""))[0].ok);
    assert_eq!(rows(shell("  ", Some(0), "")), []);
}

#[test]
fn hk10_one_edit_row_per_path() {
    let paths = ["src/a.rs", "/w/app/src/../src/b.rs", "./src/a.rs", "/etc/x"];
    let kind = ToolKind::Edit {
        paths: paths.map(str::to_owned).to_vec(),
    };
    let edit = call("Edit", kind, json!({}));
    let got = rows(after(edit.clone(), outcome("done")));
    let shown: Vec<_> = got.iter().map(|r| (r.key.as_str(), r.body.as_str())).collect();
    assert_eq!(
        shown,
        [
            ("/w/app/src/a.rs", "src/a.rs"),
            ("/w/app/src/b.rs", "src/b.rs"),
            ("/w/app/src/a.rs", "src/a.rs"),
            ("/etc/x", "/etc/x")
        ]
    );
    assert!(got.iter().all(|r| r.kind == EventKind::Edit && r.ok));

    let mut failed = outcome("String to replace not found in file.\n");
    failed.is_error = true;
    let got = rows(after(edit, failed));
    assert_eq!((got[0].kind, got[0].ok), (EventKind::ToolError, false));
    assert_eq!(got[0].body, "Edit src/a.rs: String to replace not found in file.");
    assert_eq!(got[0].key, "/w/app/src/a.rs");
}

fn read(input: Value, is_error: bool) -> Payload {
    let kind = ToolKind::Read {
        path: "/x".to_owned(),
        bounded: false,
    };
    let mut result = outcome("File does not exist.");
    result.is_error = is_error;
    after(call("Read", kind, input), result)
}

#[test]
fn hk10_tool_error_with_canonical_input() {
    let got = rows(read(
        json!({"file_path": "/x", "a": {"d": 1, "c": [true, null]}}),
        true,
    ));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].kind, EventKind::ToolError);
    assert_eq!(
        got[0].key,
        r#"Read {"a":{"c":[true,null],"d":1},"file_path":"/x"}"#
    );
    assert_eq!(got[0].body, "Read /x: File does not exist.");
    // The order of the fields does not matter.
    let again = rows(read(
        json!({"a": {"c": [true, null], "d": 1}, "file_path": "/x"}),
        true,
    ));
    assert_eq!(again[0].key, got[0].key);
    // Long strings do not bloat the key.
    let long = rows(read(json!({"content": "x".repeat(9_000)}), true));
    assert_eq!(long[0].key, r#"Read {"content":(9000 B)}"#);
    // A success gives no row of its own.
    assert_eq!(rows(read(json!({}), false)), []);
}

/// Turns rows into events, as the store does.
fn stored(rows: Vec<NewEvent>) -> Vec<Event> {
    let events = rows.into_iter().enumerate().map(|(i, row)| {
        let mut event = common::event(i64::try_from(i).unwrap() + 1, 1, row.kind, &row.key, &row.body);
        event.ok = row.ok;
        event.exit_code = row.exit_code;
        event.tool = row.tool;
        event
    });
    events.collect()
}

#[test]
fn cs3_rows_close_the_error_of_the_same_input() {
    let block = |rows: Vec<NewEvent>| state_block(&stored(rows), &Weights::default(), "ctx_resume", 2_048);
    let error = rows(shell("cargo  test", Some(101), "error: x"));
    assert!(block(error.clone()).contains("- exit 101: cargo test => error: x\n"));
    assert_eq!(
        block([error, rows(shell("cargo test", Some(0), ""))].concat()),
        ""
    );

    let error = rows(read(json!({"file_path": "/x"}), true));
    assert!(block(error.clone()).contains("- Read /x: File does not exist.\n"));
    let closing = resolving_row(&hook(read(json!({"file_path": "/x"}), false))).unwrap();
    assert_eq!(block([error, vec![closing]].concat()), "");
    assert_eq!(resolving_row(&hook(read(json!({}), true))), None);
    assert_eq!(resolving_row(&hook(shell("ls", Some(0), ""))), None);
}

#[test]
fn hk10_own_tools() {
    for tool in [
        "ctx_search",
        "ctx_resume",
        "ctx_stats",
        "ctx_doctor",
        "ctx_index",
        "ctx_batch",
        "ctx_purge",
    ] {
        let mut result = outcome("exit 1 · 3 B · sandbox bwrap\nerr");
        result.is_error = true;
        let own = call(
            tool,
            ToolKind::Own {
                tool: tool.to_owned(),
            },
            json!({"code": "x"}),
        );
        assert_eq!(rows(after(own, result)), [], "{tool}");
    }
}

#[test]
fn hk10_a_run_of_ours_gives_a_command_row() {
    let row = run_row("ctx_execute", "make  x", Some(2), true, "make: error\n").unwrap();
    assert_eq!(
        (row.key.as_str(), row.exit_code, row.ok),
        ("make x", Some(2), false)
    );
    assert_eq!(row.body, "make  x\n=> make: error");
    let stopped = run_row("ctx_execute", "make x", None, true, "").unwrap();
    assert!(!stopped.ok && stopped.exit_code.is_none());
    // The caller knows that this exit code was an answer.
    assert!(run_row("ctx_batch", "grep x y", Some(1), false, "").unwrap().ok);
}

#[test]
fn hk10_other_events_give_no_rows() {
    let pre = Payload::PreTool {
        call: call("Read", ToolKind::Other, json!({})),
    };
    for payload in [
        Payload::PreCompact,
        pre,
        Payload::SessionStart {
            source: cm_core::event::StartSource::Compact,
        },
    ] {
        assert_eq!(rows(payload), []);
    }
}

#[test]
fn hk10b_prompts_that_the_agent_wrote() {
    for text in [
        "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>",
        "<system-reminder>x</system-reminder>\n<task-notification>y</task-notification>",
        "<task-notification>never closed",
        "<teammate-message from=\"a\">hi</teammate-message>",
        "<environment_context>\n  <cwd>/w</cwd>\n</environment_context>",
        "<local-command-stdout>ok</local-command-stdout>",
        "This session is being continued from a previous conversation that ran out of context.",
        "[Request interrupted by user for tool use]",
    ] {
        assert!(is_agent_prompt(text), "{text}");
        assert_eq!(rows(prompt(text)), [], "{text}");
    }
    for (text, typed) in [
        ("<div>fix this</div>", "<div>fix this</div>"),
        (
            "what does <task-notification> mean?",
            "what does <task-notification> mean?",
        ),
        ("<system-reminder>date</system-reminder>\nfix it", "fix it"),
        (
            "fix it\n<system-reminder>a</system-reminder>\n<system-reminder>b</system-reminder>",
            "fix it",
        ),
        (
            "<task-notifications>x</task-notifications>",
            "<task-notifications>x</task-notifications>",
        ),
    ] {
        assert!(!is_agent_prompt(text), "{text}");
        assert_eq!(rows(prompt(text))[0].body, typed);
    }
    assert!(!is_agent_prompt(""));
    // The main agent writes the prompt of a subagent.
    let mut event = hook(prompt("look for x"));
    event.subagent = Some(Subagent {
        id: "1".to_owned(),
        kind: None,
        route: Route::Tools,
    });
    assert_eq!(journal_rows(&AGENT, &event, None), []);
}

fn ask(input: Value, raw: Value, text: &str) -> Vec<(EventKind, String, String)> {
    let mut result = outcome(text);
    result.raw = raw;
    rows(after(call("ask", ToolKind::Question, input), result))
        .into_iter()
        .map(|r| (r.kind, r.key, r.body))
        .collect()
}

fn decided(question: &str, answer: &str) -> (EventKind, String, String) {
    (
        EventKind::Decision,
        question.to_owned(),
        format!("{question} → {answer}"),
    )
}

/// Two questions in the shape that most agents share.
fn two_questions() -> Value {
    json!({"questions": [
        {"id": "db", "header": "Store", "question": "Which \"store\"?", "multiSelect": false,
         "options": [{"label": "SQLite", "description": "one file"}, {"label": "Postgres", "description": "server"}]},
        {"id": "os", "header": "Systems", "question": "Which systems?", "multiSelect": true,
         "options": [{"label": "Linux", "description": ""}, {"label": "macOS", "description": ""}]}
    ]})
}

#[test]
fn hk10_decisions_from_each_question_tool() {
    let both = [
        decided("Which \"store\"?", "SQLite"),
        decided("Which systems?", "Linux, macOS"),
    ];
    for (agent, raw, text) in [
        (
            "Claude Code",
            json!({"questions": [], "answers": {"Which \"store\"?": "SQLite", "Which systems?": "Linux, macOS"}}),
            "",
        ),
        (
            "Codex",
            json!({"answers": {"db": {"answers": ["SQLite"]}, "os": {"answers": ["Linux", "macOS"]}}}),
            "",
        ),
        (
            "Codex as text",
            json!(
                "{\"answers\":{\"db\":{\"answers\":[\"SQLite\"]},\"os\":{\"answers\":[\"Linux\",\"macOS\"]}}}"
            ),
            "",
        ),
        (
            "Gemini CLI",
            json!({"llmContent": "x"}),
            "{\"answers\":{\"0\":\"SQLite\",\"1\":\"Linux, macOS\"}}",
        ),
        (
            "OpenCode",
            json!({"title": "Asked", "metadata": {"answers": [["SQLite"], ["Linux", "macOS"]]}}),
            "",
        ),
        (
            "OpenCode as text",
            Value::Null,
            "User has answered your questions: \"Which \"store\"?\"=\"SQLite\", \"Which systems?\"=\"Linux, macOS\". You can now continue with the user's answers in mind.",
        ),
        (
            "Qwen Code as text",
            Value::Null,
            "User has provided the following answers:\n\n**Store**: SQLite\n**Systems**: Linux, macOS",
        ),
        (
            "VS Code",
            json!({"content": [{"type": "text", "text": "{\"answers\":{\"Store\":{\"selected\":[\"SQLite\"],\"freeText\":null,\"skipped\":false},\"Systems\":{\"selected\":[\"Linux\",\"macOS\"],\"freeText\":null,\"skipped\":false}}}"}]}),
            "",
        ),
        (
            "OMP",
            json!({"content": [{"type": "text", "text": "ok"}], "details": {"results": [
                {"id": "db", "question": "Which \"store\"?", "options": ["SQLite", "Postgres"], "multi": false, "selectedOptions": ["SQLite"]},
                {"id": "os", "question": "Which systems?", "options": ["Linux", "macOS"], "multi": true, "selectedOptions": ["Linux", "macOS"]}]}}),
            "",
        ),
    ] {
        assert_eq!(ask(two_questions(), raw, text), both, "{agent}");
    }

    let one = json!({"question": "Go on?", "choices": ["Yes", "No"], "allow_freeform": true});
    assert_eq!(
        ask(one.clone(), Value::Null, "User selected: Yes"),
        [decided("Go on?", "Yes")]
    );
    assert_eq!(
        ask(one.clone(), Value::Null, "User responded: only on Linux"),
        [decided("Go on?", "only on Linux")]
    );
    assert_eq!(ask(one.clone(), Value::Null, "no"), [decided("Go on?", "No")]);
    assert_eq!(
        ask(
            one,
            json!({"details": {"question": "Go on?", "selectedOptions": ["Yes"], "customInput": "but slowly"}}),
            ""
        ),
        [decided("Go on?", "Yes, but slowly")]
    );
}

#[test]
fn hk10_a_question_without_an_answer_stays_open() {
    let open = [
        (
            EventKind::Question,
            "Which \"store\"?".to_owned(),
            "[\"SQLite\",\"Postgres\"]".to_owned(),
        ),
        (
            EventKind::Question,
            "Which systems?".to_owned(),
            "[\"Linux\",\"macOS\"]".to_owned(),
        ),
    ];
    assert_eq!(ask(two_questions(), Value::Null, "Waiting for the user."), open);
    assert_eq!(ask(two_questions(), json!({"answers": {}}), ""), open);
    assert_eq!(ask(two_questions(), json!({"answers": [[], []]}), ""), open);
    // One of two.
    let half = ask(
        two_questions(),
        json!({"answers": {"Which systems?": "Linux"}}),
        "",
    );
    assert_eq!(half, [open[0].clone(), decided("Which systems?", "Linux")]);
    // Dismissed, and asked but not answered yet.
    let mut result = outcome("The user doesn't want to proceed with this tool use.");
    result.is_error = true;
    let question = call("AskUserQuestion", ToolKind::Question, two_questions());
    for payload in [
        after(question.clone(), result),
        Payload::PreTool { call: question },
    ] {
        let got: Vec<_> = rows(payload)
            .into_iter()
            .map(|r| (r.kind, r.key, r.body))
            .collect();
        assert_eq!(got, open);
    }
    // Inputs of an unknown shape give nothing and do not panic.
    for input in [
        Value::Null,
        json!([]),
        json!({"questions": "x"}),
        json!({"questions": [1, {}, {"question": ""}]}),
        json!("{"),
    ] {
        assert_eq!(
            ask(input, json!({"answers": [{"answers": {"answers": 1}}]}), "x"),
            []
        );
    }
}

#[test]
fn hk10_a_prompt_that_repeats_one_option_is_a_decision() {
    let open = |options: Value| {
        let mut event = common::event(3, 1, EventKind::Question, "Which store?", &options.to_string());
        event.tool = Some("AskUserQuestion".to_owned());
        event
    };
    let decisions = |text: &str, question: &Event| -> Vec<String> {
        let rows = journal_rows(&AGENT, &hook(prompt(text)), Some(question));
        assert_eq!(rows[0].kind, EventKind::Prompt);
        rows.into_iter().skip(1).map(|r| r.body).collect()
    };
    let two = open(json!(["SQLite (Recommended)", "Postgres"]));
    assert_eq!(decisions("sqlite", &two), ["Which store? → SQLite (Recommended)"]);
    assert_eq!(decisions(" Postgres. ", &two), ["Which store? → Postgres"]);
    for text in [
        "SQLite or Postgres?",
        "use Postgres",
        "neither",
        "SQLite, but with WAL",
    ] {
        assert_eq!(decisions(text, &two), Vec::<String>::new(), "{text}");
    }
    // Two options that read the same cannot be told apart.
    assert_eq!(
        decisions("yes", &open(json!(["Yes", "yes"]))),
        Vec::<String>::new()
    );
    let mut other = two;
    other.kind = EventKind::Decision;
    assert_eq!(decisions("Postgres", &other), Vec::<String>::new());
}
