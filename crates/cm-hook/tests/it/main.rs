//! The hook pipeline through `handle` and `run`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value
)]

mod world;

use std::sync::Arc;

use cm_core::AgentId::{ClaudeCode, Codex, CopilotCli, VsCode};
use cm_core::agent::{Capabilities, CompactionDelivery, ReplaceScope};
use cm_core::consts::{HOOK_INPUT_MAX, REPLACE_TRIGGER};
use cm_core::context::SessionId;
use cm_core::event::{
    HookEffects, HostReply, Payload, Route, StartSource, ToolCall, ToolKind, ToolOutcome, Verdict,
};
use cm_core::fakes::FakePolicy;
use cm_core::policy::{GateVerdict, PostDecision, PreDecision};
use cm_core::store::{EventKind, Filter, SourceId, Store as _};
use serde_json::json;

use world::{ALL, LostBets, NoStores, PlainAdapter, Spy, World, agent, outcome, own, read, shell};

fn spy(answers: FakePolicy) -> Spy {
    Spy {
        answers,
        ..Spy::default()
    }
}

fn gate(gate: GateVerdict) -> Spy {
    spy(FakePolicy {
        gate,
        ..FakePolicy::default()
    })
}

fn replacing() -> Spy {
    let post = PostDecision::Replace {
        rule: "large".to_owned(),
        budget: 256,
    };
    spy(FakePolicy {
        post,
        ..FakePolicy::default()
    })
}

fn reason() -> String {
    "because".to_owned()
}

/// A log with one line that stands out.
fn log() -> String {
    let line = |i| match i {
        200 => "error: the pelican is missing".to_owned(),
        _ => format!("step {i} is done"),
    };
    (0..400).map(line).collect::<Vec<_>>().join("\n")
}

fn replaced(verdict: Verdict) -> String {
    match verdict {
        Verdict::Replace { text } => text,
        other => panic!("not replaced: {other:?}"),
    }
}

// ---- Before a tool ----

/// HK-1b: rules see the original, and the policy sees redacted facts.
#[test]
fn rules_come_first_on_the_original_input_and_the_policy_sees_no_secret() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    assert_eq!(world.before(shell("login SECRET")), Verdict::Continue);
    let log = world.spy.log.lock().unwrap();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(
        log[0].starts_with("gate") && log[0].matches("SECRET").count() == 2,
        "{log:?}"
    );
    assert!(
        log[1].starts_with("policy") && !log[1].contains("SECRET"),
        "{log:?}"
    );
    assert_eq!(log[1].matches("[redacted:test]").count(), 2, "{log:?}");
}

/// HK-3: a user rule decides before the policy is asked.
#[test]
fn a_user_rule_denies_or_asks() {
    let world = World::new(
        agent(ClaudeCode, ALL),
        gate(GateVerdict::Deny { reason: reason() }),
    );
    assert_eq!(world.before(shell("x")), Verdict::Deny { reason: reason() });
    assert_eq!(world.spy.log.lock().unwrap().len(), 1);

    let ask = || gate(GateVerdict::Ask { reason: reason() });
    let world = World::new(agent(ClaudeCode, ALL), ask());
    assert_eq!(world.before(shell("x")), Verdict::Ask { reason: reason() });
    // This agent asks by itself. An ask from the hook would be lowered to a denial.
    let world = World::new(agent(Codex, Capabilities { ask: false, ..ALL }), ask());
    assert_eq!(world.before(shell("x")), Verdict::Continue);
}

/// HK-9: one denial says nothing about the other calls of a parallel batch.
#[test]
fn every_call_of_a_batch_is_checked() {
    let denied = gate(GateVerdict::Deny { reason: reason() });
    let world = World::new(agent(ClaudeCode, ALL), denied);
    for command in ["one", "two", "two"] {
        assert_eq!(world.before(shell(command)), Verdict::Deny { reason: reason() });
    }
    let log = world.spy.log.lock().unwrap();
    let seen: Vec<_> = log
        .iter()
        .map(|l| (l.starts_with("gate"), l.contains("two")))
        .collect();
    assert_eq!(seen, [(true, false), (true, true), (true, true)]);
}

/// HK-3: the policy's decision reaches the agent with its reason.
#[test]
fn the_policy_denies_or_asks() {
    for (pre, verdict) in [
        (
            PreDecision::Deny {
                rule: "r".to_owned(),
                reason: reason(),
            },
            Verdict::Deny { reason: reason() },
        ),
        (
            PreDecision::Ask {
                rule: "r".to_owned(),
                reason: reason(),
            },
            Verdict::Ask { reason: reason() },
        ),
    ] {
        let world = World::new(
            agent(ClaudeCode, ALL),
            spy(FakePolicy {
                pre,
                ..FakePolicy::default()
            }),
        );
        assert_eq!(world.before(shell("x")), verdict);
    }
}

/// HK-1c: unreadable rules are an error of the hook, and `run` turns that into "continue".
#[test]
fn unreadable_rules_do_not_decide() {
    let spy = Spy {
        unreadable_rules: true,
        ..Spy::default()
    };
    let world = World::new(agent(ClaudeCode, ALL), spy);
    let call = shell("x");
    let error = world.handle(&world.event(Payload::PreTool { call })).unwrap_err();
    assert!(error.to_string().contains("settings.json"), "{error}");
}

/// HK-2, MC-5b: our tools pass, and the destructive ones ask where the agent can.
#[test]
fn our_own_tools_pass_and_destructive_ones_ask() {
    let deny = || gate(GateVerdict::Deny { reason: reason() });
    let world = World::new(agent(ClaudeCode, ALL), deny());
    assert_eq!(world.before(own("ctx_execute")), Verdict::Continue);
    assert_eq!(world.after(own("ctx_search"), &log()), Verdict::Continue);
    for tool in ["ctx_purge", "ctx_upgrade"] {
        assert!(matches!(world.before(own(tool)), Verdict::Ask { .. }), "{tool}");
        let cannot = World::new(agent(Codex, Capabilities { ask: false, ..ALL }), deny());
        assert_eq!(cannot.before(own(tool)), Verdict::Continue, "{tool}");
    }
    assert_eq!(world.store().health(false).unwrap().sources, 0);
}

/// HK-11: an allowed call without a recording opens no store.
#[test]
fn an_allowed_call_does_not_open_the_store() {
    let mut world = World::new(agent(ClaudeCode, ALL), Spy::default());
    let stores = Arc::new(NoStores::default());
    world.services.stores = Arc::<NoStores>::clone(&stores);
    assert_eq!(world.before(shell("ls")), Verdict::Continue);
    assert_eq!(*stores.0.lock().unwrap(), 0);
}

/// CS-3: a success is journalled only when it closes an open error of the same call.
#[test]
fn a_success_closes_the_error_of_the_same_call_once() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    let rows = || {
        let rows = world.store().session_events(&world.ctx().session).unwrap();
        rows.iter().map(|e| (e.kind, e.ok)).collect::<Vec<_>>()
    };
    world.after(read("a.txt", false), "fine");
    assert_eq!(rows(), []);
    let failed = ToolOutcome {
        is_error: true,
        ..outcome("no such file")
    };
    world.after_in(None, read("a.txt", false), failed);
    world.after(read("b.txt", false), "another file");
    world.after(read("a.txt", false), "fine");
    world.after(read("a.txt", false), "fine again");
    assert_eq!(
        rows(),
        [(EventKind::ToolError, false), (EventKind::ToolError, true)]
    );
}

/// HK-10: a question is remembered, and a prompt that repeats an option is the decision.
#[test]
fn a_prompt_that_repeats_an_offered_option_is_a_decision() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    let question = ToolCall {
        host_name: "AskUserQuestion".to_owned(),
        kind: ToolKind::Question,
        input: json!({"questions": [{"question": "Which database?",
            "options": [{"label": "SQLite"}, {"label": "Postgres"}]}]}),
    };
    assert_eq!(world.before(question), Verdict::Continue);
    world
        .handle(&world.event(Payload::Prompt {
            text: "sqlite".to_owned(),
        }))
        .unwrap();
    let decision = world
        .store()
        .latest_event(&world.ctx().session, EventKind::Decision, None)
        .unwrap()
        .unwrap();
    assert!(decision.body.contains("SQLite"), "{}", decision.body);
}

/// PO-5: a recording is kept, and a broken store does not change the decision.
#[test]
fn a_decision_is_recorded_and_stands_without_its_recording() {
    let recording = || Spy {
        records: true,
        answers: FakePolicy {
            pre: PreDecision::Deny {
                rule: "r".to_owned(),
                reason: reason(),
            },
            ..FakePolicy::default()
        },
        ..Spy::default()
    };
    let mut world = World::new(agent(ClaudeCode, ALL), recording());
    assert_eq!(world.before(shell("x")), Verdict::Deny { reason: reason() });
    assert_eq!(
        world.store().recordings(9).unwrap()[0].recording.entry,
        "pre_tool"
    );
    world.services.stores = Arc::new(NoStores::default());
    assert_eq!(world.before(shell("x")), Verdict::Deny { reason: reason() });
}

// ---- After a tool ----

/// HK-6: stored in full, and the reply names the size, the handle and both calls.
#[test]
fn a_large_result_is_stored_and_replaced() {
    let world = World::new(agent(ClaudeCode, ALL), replacing());
    let text = replaced(world.after(shell("cargo test"), &log()));
    assert!(
        text.contains(&format!("This result has {} B.", log().len())),
        "{text}"
    );
    assert!(text.contains("error: the pelican is missing"), "{text}");
    let ranked = r#"mcp__cm__ctx_search {"queries":["error failed warning"],"source":"s1"}"#;
    assert!(text.contains(ranked), "{text}");
    assert!(
        text.contains(r#"mcp__cm__ctx_search {"queries":[""],"source":"s1"}"#),
        "{text}"
    );
    assert!(text.len() < 700, "{} B", text.len());

    let (ctx, store) = (world.ctx(), world.store());
    let page = store.read(&ctx, SourceId(1), 0, usize::MAX).unwrap();
    assert_eq!((page.label.as_str(), page.text), ("Bash: cargo test", log()));
    let usage = store.usage(&ctx).unwrap().session;
    assert_eq!(usage.len(), 1);
    assert_eq!(
        (usage[0].produced, usage[0].returned),
        (log().len() as u64, text.len() as u64)
    );
}

/// HK-6b: what a person would look for is there, whatever the command is called.
#[test]
fn the_excerpt_of_a_command_shows_problems_and_the_end() {
    let shown = |log: String| {
        let world = World::new(agent(ClaudeCode, ALL), replacing());
        replaced(world.after(shell("cat deploy.sh; ./deploy.sh"), &log))
    };
    let deploy = |i: u32| format!("deploy cart eu-{i}: release rel-{i:08x} took {i} ms ok\n");
    let many: String = (0..300).map(deploy).collect();

    let one = format!("{many}warning: the certificate expires in 9 days\n{many}done: 600 deployments\n");
    let text = shown(one);
    assert!(
        text.contains("\n…\nwarning: the certificate expires in 9 days\n…\n"),
        "{text}"
    );
    assert!(text.ends_with("done: 600 deployments"), "{text}");
    assert!(text.contains("1 of 1 lines with words such as error"), "{text}");

    // A warning that repeats does not hide an error.
    let retry = |i: u32| {
        format!(
            "10:{i:03} WARN retry {i}, connection error, recovered\n{}",
            deploy(i)
        )
    };
    let noisy: String = (0..300).map(retry).collect();
    let text = shown(format!("{noisy}test sync::resume FAILED\n{noisy}"));
    assert!(text.contains("test sync::resume FAILED"), "{text}");
    assert!(text.contains("of 601 lines"), "{text}");
    assert!(text.len() < 700, "{} B", text.len());

    let text = shown(many);
    assert!(text.contains("No line has words such as error"), "{text}");
    assert!(text.ends_with("took 299 ms ok"), "{text}");

    // One line without an end, and characters of several bytes.
    let text = shown("é".repeat(5_000));
    assert!(text.ends_with("éé") && text.len() < 700, "{text}");
}

/// HK-6: 4,096 B is not yet large.
#[test]
fn a_result_at_the_trigger_is_left_alone() {
    let world = World::new(agent(ClaudeCode, ALL), replacing());
    assert_eq!(
        world.after(shell("x"), &"y".repeat(REPLACE_TRIGGER)),
        Verdict::Continue
    );
    assert_eq!(world.store().health(false).unwrap().sources, 0);
    replaced(world.after(shell("x"), &"y".repeat(REPLACE_TRIGGER + 1)));
}

/// HK-6: what stays whole, also when the policy wants a replacement. The text is stored all the same.
#[test]
fn some_results_always_stay_whole() {
    let world = World::new(agent(ClaudeCode, ALL), replacing());
    std::fs::create_dir_all(world.home.join("skills/deploy")).unwrap();
    std::fs::create_dir_all(world.app.join("docs")).unwrap();
    let skill = world.home.join("skills/deploy/reference.txt");
    std::fs::write(&skill, "x").unwrap();
    std::os::unix::fs::symlink(&skill, world.app.join("docs/link.txt")).unwrap();
    let skill = skill.display().to_string();
    let failed = ToolOutcome {
        is_error: true,
        exit_code: Some(2),
        ..outcome(&log())
    };
    let mixed = ToolOutcome {
        text_only: false,
        ..outcome(&log())
    };
    let cases = [
        (read("big.log", true), outcome(&log())),
        (read("docs/AGENTS.md", false), outcome(&log())),
        (read(&skill, false), outcome(&log())),
        (read("docs/link.txt", false), outcome(&log())),
        (shell(&format!("cat '{skill}'")), outcome(&log())),
        (shell("cat docs/CLAUDE.md | head -500"), outcome(&log())),
        (shell("make"), failed),
        (shell("plot"), mixed),
    ];
    let count = cases.len() as u64;
    for (call, result) in cases {
        let name = format!("{call:?}");
        assert_eq!(world.after_in(None, call, result), Verdict::Continue, "{name}");
    }
    assert_eq!(world.store().health(false).unwrap().sources, count);
}

/// Section 10: Codex replaces MCP results only, and other agents none.
#[test]
fn the_agents_replace_scope_is_respected() {
    let mcp = || ToolCall {
        host_name: "mcp__github__list".to_owned(),
        kind: ToolKind::ForeignMcp {
            server: "github".to_owned(),
            tool: "list".to_owned(),
        },
        input: json!({"repo": "x"}),
    };
    let only_mcp = Capabilities {
        replace: ReplaceScope::McpOnly,
        ..ALL
    };
    let world = World::new(agent(Codex, only_mcp), replacing());
    assert_eq!(world.after(shell("x"), &log()), Verdict::Continue);
    replaced(world.after(mcp(), &log()));
    let world = World::new(
        agent(
            VsCode,
            Capabilities {
                replace: ReplaceScope::None,
                ..ALL
            },
        ),
        replacing(),
    );
    assert_eq!(world.after(mcp(), &log()), Verdict::Continue);
    assert!(!world.spy.post.lock().unwrap()[0].can_replace);
    assert_eq!(world.store().health(false).unwrap().sources, 1);
}

/// HK-8: the named alternative is one that the subagent can call.
#[test]
fn a_subagent_gets_a_way_back_that_it_has() {
    let world = World::new(agent(ClaudeCode, ALL), replacing());
    let after = |route, call| world.after_in(Some(route), call, outcome(&log()));
    assert!(replaced(after(Route::Tools, shell("x"))).contains("mcp__cm__ctx_search"));
    let text = replaced(after(Route::Shell, shell("make all")));
    assert!(
        text.contains("context-mode-rs search --source s2 'error failed warning'"),
        "{text}"
    );
    assert!(
        text.contains("context-mode-rs search --source s2 ''") && !text.contains("mcp__"),
        "{text}"
    );
    let text = replaced(after(Route::Read, read("big.log", false)));
    assert!(
        text.contains("Read a part of big.log with Read") && !text.contains("search"),
        "{text}"
    );
    assert_eq!(after(Route::Read, shell("x")), Verdict::Continue);
    assert_eq!(after(Route::None, read("big.log", false)), Verdict::Continue);
}

/// HK-7: a command whose output was read back is not replaced again, and another command is.
#[test]
fn a_lost_bet_is_not_repeated() {
    let mut world = World::new(agent(ClaudeCode, ALL), replacing());
    world.services.stores = Arc::new(LostBets(world.store()));
    assert_eq!(world.after(shell(" make\n"), &log()), Verdict::Continue);
    assert!(world.spy.post.lock().unwrap()[0].lost_bet);
    replaced(world.after(shell("make other"), &log()));
}

/// HK-12: no secret reaches the store or the policy.
#[test]
fn results_are_redacted_before_they_are_stored() {
    let world = World::new(agent(ClaudeCode, ALL), replacing());
    let text = replaced(world.after(shell("echo SECRET"), &format!("token SECRET\n{}", log())));
    assert!(!text.contains("SECRET"), "{text}");
    let page = world
        .store()
        .read(&world.ctx(), SourceId(1), 0, usize::MAX)
        .unwrap();
    assert!(page.text.starts_with("token [redacted:test]\n"));
    assert_eq!(page.label, "Bash: echo [redacted:test]");
    let seen = world.spy.log.lock().unwrap().join("\n");
    assert!(!seen.contains("SECRET"));
}

/// A replacement that would not save anything is not one.
#[test]
fn a_replacement_is_smaller_than_the_original() {
    let post = PostDecision::Replace {
        rule: "r".to_owned(),
        budget: usize::MAX,
    };
    let world = World::new(
        agent(ClaudeCode, ALL),
        spy(FakePolicy {
            post,
            ..FakePolicy::default()
        }),
    );
    let text = "error line\n".repeat(400);
    assert_eq!(world.after(shell("x"), &text), Verdict::Continue);
    let usage = world.store().usage(&world.ctx()).unwrap().session;
    assert_eq!(usage[0].produced, usage[0].returned);
}

/// IX-6: a repeated command gives its label to the newest result, and parts of a file keep their own.
#[test]
fn a_label_finds_the_newest_result() {
    let store_only = spy(FakePolicy {
        post: PostDecision::Store,
        ..FakePolicy::default()
    });
    let world = World::new(agent(ClaudeCode, ALL), store_only);
    world.after(shell("make"), &log());
    world.after(shell("make"), &format!("{}\nagain", log()));
    let file = world.app.join("big.rs").display().to_string();
    world.after(read(&file, true), &log());
    let find = |label: &str| {
        let filter = Filter {
            source: Some(label.to_owned()),
            ..Filter::default()
        };
        world.store().find_source(&world.ctx(), &filter).unwrap()
    };
    assert_eq!(find("Bash: make"), Some(SourceId(2)));
    assert_eq!(find("Read: big.rs"), Some(SourceId(3)));
}

/// The model's own edits are not worth a copy.
#[test]
fn edits_are_not_stored() {
    let world = World::new(agent(ClaudeCode, ALL), replacing());
    let call = ToolCall {
        host_name: "Edit".to_owned(),
        kind: ToolKind::Edit {
            paths: vec!["a.rs".to_owned()],
        },
        input: json!({"file_path": "a.rs"}),
    };
    assert_eq!(world.after(call, &log()), Verdict::Continue);
    assert_eq!(world.store().health(false).unwrap().sources, 0);
}

// ---- Sessions ----

/// CS-7: agents with a session start after the compaction get the block there, and the session counts as compacted.
#[test]
fn a_compacted_session_start_marks_the_session() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    let start = |source| {
        world
            .handle(&world.event(Payload::SessionStart { source }))
            .unwrap()
    };
    let compacted = || world.store().recall_state(&SessionId::new("s-1")).unwrap().0;
    for source in [StartSource::Startup, StartSource::Resume, StartSource::Clear] {
        assert_eq!(start(source), HookEffects::default());
    }
    world.handle(&world.event(Payload::PreCompact)).unwrap();
    assert!(!compacted(), "this agent delivers at the session start");
    start(StartSource::Compact);
    assert!(compacted());
}

/// CS-7: other agents get it with the next prompt, once.
#[test]
fn a_pending_compaction_is_delivered_once() {
    let next_prompt = Capabilities {
        compaction: CompactionDelivery::NextPrompt,
        ..ALL
    };
    let world = World::new(agent(CopilotCli, next_prompt), Spy::default());
    let pending = || {
        world
            .store()
            .take_compaction_pending(&SessionId::new("s-1"))
            .unwrap()
    };
    let prompt = || {
        world
            .handle(&world.event(Payload::Prompt {
                text: "go on".to_owned(),
            }))
            .unwrap()
    };
    world.handle(&world.event(Payload::PreCompact)).unwrap();
    assert!(pending());
    world.handle(&world.event(Payload::PreCompact)).unwrap();
    prompt();
    assert!(!pending(), "the prompt took the flag");
}

/// CS-7, context.rs: a session without an id gets nothing, and neither does a subagent.
#[test]
fn unknown_sessions_and_subagents_are_not_marked() {
    let next_prompt = Capabilities {
        compaction: CompactionDelivery::NextPrompt,
        ..ALL
    };
    let world = World::new(agent(CopilotCli, next_prompt), Spy::default());
    let mut event = world.event(Payload::PreCompact);
    event.session = SessionId::default();
    world.handle(&event).unwrap();
    assert!(
        !world
            .store()
            .take_compaction_pending(&SessionId::default())
            .unwrap()
    );
    let mut event = world.event(Payload::PreCompact);
    event.subagent = Some(cm_core::event::Subagent {
        id: "a".to_owned(),
        kind: None,
        route: Route::Tools,
    });
    world.handle(&event).unwrap();
    assert!(
        !world
            .store()
            .take_compaction_pending(&SessionId::new("s-1"))
            .unwrap()
    );
}

/// CS-8: without a compaction, nothing is added to a prompt.
#[test]
fn a_prompt_gets_nothing_without_a_compaction() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    for text in ["fix the pelican", "what about the pelican?", "  "] {
        let effects = world
            .handle(&world.event(Payload::Prompt {
                text: text.to_owned(),
            }))
            .unwrap();
        assert_eq!(effects, HookEffects::default());
    }
}

/// HK-10b, HK-12: a notice from the agent is a source and not a prompt.
#[test]
fn a_notice_written_by_the_agent_is_stored_as_a_source() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    let text =
        "<task-notification>\n<status>completed</status>\nBuild finished with SECRET\n</task-notification>";
    let effects = world
        .handle(&world.event(Payload::Prompt {
            text: text.to_owned(),
        }))
        .unwrap();
    assert_eq!(effects, HookEffects::default());
    let page = world
        .store()
        .read(&world.ctx(), SourceId(1), 0, usize::MAX)
        .unwrap();
    assert_eq!(page.label, "notice: Build finished with [redacted:test]");
    assert!(page.text.starts_with("<task-notification>") && !page.text.contains("SECRET"));
    assert_eq!(world.store().session_events(&SessionId::new("s-1")).unwrap(), []);
}

// ---- The whole hook ----

/// HK-1: whatever arrives, the agent continues.
#[test]
fn bad_input_gives_the_neutral_reply() {
    let world = World::new(agent(ClaudeCode, ALL), Spy::default());
    let run = |input: &[u8]| cm_hook::run(&world.services, &world.env(), input, 1_000);
    let huge = vec![b' '; HOOK_INPUT_MAX + 1];
    for input in [&b""[..], b"not json", b"\xff\xfe", b"{}", huge.as_slice()] {
        let reply = run(input);
        assert_eq!((reply.stdout.as_str(), reply.exit), ("", 0));
        assert!(reply.stderr.starts_with("context-mode-rs: "), "{}", reply.stderr);
        assert_eq!(reply.stderr.lines().count(), 1, "{}", reply.stderr);
    }
    let cwd = world.app.display();
    let other_event = format!(r#"{{"cwd": "{cwd}"}}"#);
    assert_eq!(run(other_event.as_bytes()), HostReply::default());
    // A character that the agent cut in half does not lose the event.
    let cut = [
        format!(r#"{{"cwd": "{cwd}", "prompt": "a"#).as_bytes(),
        b"\xe2\x82\"}",
    ]
    .concat();
    assert_eq!(run(&cut).stdout, "claude-code Continue");
}

/// HK-1: a broken store. Agents that show stderr to the user get none.
#[test]
fn a_broken_store_lets_the_agent_continue() {
    for (id, logs) in [(ClaudeCode, true), (VsCode, false)] {
        let mut world = World::new(agent(id, ALL), Spy::default());
        world.services.stores = Arc::new(NoStores::default());
        let input = json!({"cwd": world.app, "prompt": "go"}).to_string();
        let reply = cm_hook::run(&world.services, &world.env(), input.as_bytes(), 1_000);
        assert_eq!(reply.stdout, format!("{id} Continue"));
        let expected = if logs {
            "context-mode-rs: INTERNAL: the store is broken\n"
        } else {
            ""
        };
        assert_eq!(reply.stderr, expected);
    }
}

/// Section 10: a shared hook file. The event is stored under the agent that sent it.
#[test]
fn the_sender_of_the_event_picks_the_adapter() {
    let mut world = World::new(agent(CopilotCli, ALL), Spy::default());
    world.services.adapter = Arc::new(PlainAdapter {
        profile: agent(CopilotCli, ALL),
        roots: Vec::new(),
        other: Some(agent(VsCode, ALL)),
    });
    let run = |from: &str| {
        let input = json!({"cwd": world.app, "prompt": "go", "from": from}).to_string();
        cm_hook::run(&world.services, &world.env(), input.as_bytes(), 1_000).stdout
    };
    assert_eq!(run("other"), "vscode Continue");
    assert_eq!(run("me"), "copilot-cli Continue");
}
