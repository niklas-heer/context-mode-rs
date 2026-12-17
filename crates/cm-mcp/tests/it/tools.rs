//! The nine tools through `call_tool`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::common::{CAP, World, named_call, outcome};
use cm_core::consts::{EXEC_TIMEOUT_MS, REPLACE_TRIGGER, REPORT_CAP, SNIPPET_MAX};
use cm_core::exec::ExitKind;
use cm_core::fakes::{FakeFetcher, FakeOps, FakePolicy, FakeRunner};
use cm_core::fetch::Fetched;
use cm_core::ops::Check;
use cm_core::policy::GateVerdict;
use cm_core::store::{EventKind, Filter, Format, NewEvent, NewSource, Origin, Scope, Store, WriteBatch};
use cm_core::{RequestCtx, SessionId};
use serde_json::{Value, json};

fn lines(n: usize) -> String {
    use std::fmt::Write as _;
    (0..n).fold(String::new(), |mut s, i| {
        let _ = writeln!(s, "line {i} äöü with some words");
        s
    })
}

fn shell(code: &str) -> Value {
    json!({ "language": "shell", "code": code })
}

fn with(mut base: Value, more: Value) -> Value {
    let more = more.as_object().unwrap().clone();
    base.as_object_mut().unwrap().extend(more);
    base
}

/// Follow `More:` lines from `args` and join the exact pages.
fn read_all(world: &World, tool: &str, mut args: Value) -> String {
    let mut text = String::new();
    loop {
        let reply = world.call(tool, args);
        assert!(!reply.is_error, "{:?}", reply.blocks);
        assert_eq!(reply.blocks.len(), 2, "SE-10: the header has its own block");
        text.push_str(&reply.blocks[1]);
        if !reply.blocks[0].contains("More: ") {
            return text;
        }
        args = named_call(&reply.blocks[0], "More: ", tool);
    }
}

fn journal(world: &World, at_ms: i64, kind: EventKind, body: &str) -> i64 {
    let ctx = RequestCtx {
        now_ms: at_ms,
        ..world.ctx()
    };
    let event = NewEvent {
        kind,
        key: "key".into(),
        body: body.into(),
        ok: true,
        exit_code: None,
        tool: None,
    };
    let batch = WriteBatch {
        events: vec![event],
        ..WriteBatch::default()
    };
    world.store().commit(&ctx, batch).unwrap().events[0]
}

fn put(world: &World, at_ms: i64, label: &str, text: &str) {
    let ctx = RequestCtx {
        now_ms: at_ms,
        ..world.ctx()
    };
    let source = NewSource {
        label: label.into(),
        text: text.into(),
        format: Format::Text,
        origin: Origin::Index,
        replace_label: true,
        index_now: true,
        key: None,
    };
    let batch = WriteBatch {
        sources: vec![source],
        ..WriteBatch::default()
    };
    world.store().commit(&ctx, batch).unwrap();
}

#[test]
fn mc_6_wrong_arguments_name_the_field_and_the_fix() {
    let world = World::new();
    world.write("a.txt", "a");
    let long = "x".repeat(700);
    let many: Vec<_> = (0..11).map(|i| i.to_string()).collect();
    let over = EXEC_TIMEOUT_MS + 1;
    for (tool, args, code, word) in [
        ("ctx_execute", json!([1]), "INVALID_ARGS", "JSON object"),
        ("ctx_execute", json!({}), "INVALID_ARGS", "`language`"),
        (
            "ctx_execute",
            json!({ "language": "shell" }),
            "INVALID_ARGS",
            "`code`",
        ),
        ("ctx_execute", shell("  "), "INVALID_ARGS", "`code`"),
        (
            "ctx_execute",
            json!({ "language": "cobol", "code": "x" }),
            "INVALID_ARGS",
            "python",
        ),
        (
            "ctx_execute",
            json!({ "language": 1, "code": "x" }),
            "INVALID_ARGS",
            "`language`",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "timeout": 1 })),
            "UNKNOWN_FIELD",
            "timeoutMs",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "timeoutMs": over })),
            "INVALID_ARGS",
            "600000",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "timeoutMs": 0 })),
            "INVALID_ARGS",
            "`timeoutMs`",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "timeoutMs": -5 })),
            "INVALID_ARGS",
            "`timeoutMs`",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "network": "yes" })),
            "INVALID_ARGS",
            "`network`",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "file": "/etc/hosts" })),
            "OUTSIDE_PROJECT",
            "/etc/hosts",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "file": "no.txt" })),
            "NOT_FOUND",
            "no.txt",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "source": "s99" })),
            "NOT_FOUND",
            "timeline",
        ),
        (
            "ctx_execute",
            with(shell("x"), json!({ "background": true })),
            "INVALID_ARGS",
            "server",
        ),
        (
            "ctx_batch",
            json!({ "commands": [], "queries": ["x"] }),
            "INVALID_ARGS",
            "`commands`",
        ),
        (
            "ctx_batch",
            json!({ "commands": ["a", " "], "queries": ["x"] }),
            "INVALID_ARGS",
            "`commands`",
        ),
        (
            "ctx_batch",
            json!({ "commands": "ls", "queries": ["x"] }),
            "INVALID_ARGS",
            "list",
        ),
        (
            "ctx_batch",
            json!({ "commands": ["ls"], "queries": [1] }),
            "INVALID_ARGS",
            "`queries`",
        ),
        (
            "ctx_batch",
            json!({ "commands": ["ls"], "queries": [""] }),
            "INVALID_ARGS",
            "empty",
        ),
        ("ctx_index", json!({}), "INVALID_ARGS", "exactly one"),
        (
            "ctx_index",
            json!({ "path": "a.txt", "content": "x" }),
            "INVALID_ARGS",
            "exactly one",
        ),
        (
            "ctx_index",
            json!({ "path": "../.." }),
            "OUTSIDE_PROJECT",
            "outside",
        ),
        (
            "ctx_index",
            json!({ "url": "file:///etc/hosts" }),
            "INVALID_ARGS",
            "https://",
        ),
        (
            "ctx_index",
            json!({ "content": " " }),
            "INVALID_ARGS",
            "`content`",
        ),
        ("ctx_search", json!({}), "INVALID_ARGS", "`queries`"),
        (
            "ctx_search",
            json!({ "queries": [""] }),
            "INVALID_ARGS",
            "`source`",
        ),
        (
            "ctx_search",
            json!({ "queries": [long] }),
            "INVALID_ARGS",
            "longer",
        ),
        (
            "ctx_search",
            json!({ "queries": many }),
            "INVALID_ARGS",
            "at most 10",
        ),
        (
            "ctx_search",
            json!({ "queries": ["x"], "scope": "all" }),
            "INVALID_ARGS",
            "project",
        ),
        (
            "ctx_search",
            json!({ "queries": ["x"], "offset": -1 }),
            "INVALID_ARGS",
            "`offset`",
        ),
        (
            "ctx_search",
            json!({ "queries": ["x"], "after": "5" }),
            "INVALID_ARGS",
            "`after`",
        ),
        (
            "ctx_search",
            json!({ "queries": [], "sort": "timeline", "offset": 1 }),
            "INVALID_ARGS",
            "`offset`",
        ),
        (
            "ctx_search",
            json!({ "queries": [], "sort": "timeline", "after": -1 }),
            "INVALID_ARGS",
            "`after`",
        ),
        (
            "ctx_search",
            json!({ "queries": [], "sort": "timeline", "after": "-1" }),
            "INVALID_ARGS",
            "`after`",
        ),
        (
            "ctx_search",
            json!({ "queries": [], "sort": "timeline", "after": "1.x" }),
            "INVALID_ARGS",
            "`after`",
        ),
        (
            "ctx_search",
            json!({ "queries": ["x"], "source": "none" }),
            "NOT_FOUND",
            "`none`",
        ),
        (
            "ctx_search",
            json!({ "queries": [""], "source": "decision" }),
            "INVALID_ARGS",
            "timeline",
        ),
        ("ctx_resume", json!({ "seq": 99 }), "NOT_FOUND", "#99"),
        ("ctx_resume", json!({ "offset": 5 }), "INVALID_ARGS", "`seq`"),
        ("ctx_stats", json!({ "x": 1 }), "UNKNOWN_FIELD", "no arguments"),
        (
            "ctx_upgrade",
            json!({ "mode": "down" }),
            "INVALID_ARGS",
            "uninstall",
        ),
        (
            "ctx_upgrade",
            json!({ "confirmDelete": true }),
            "INVALID_ARGS",
            "uninstall",
        ),
        ("ctx_purge", json!({}), "INVALID_ARGS", "exactly one"),
        (
            "ctx_purge",
            json!({ "project": false }),
            "INVALID_ARGS",
            "exactly one",
        ),
        (
            "ctx_purge",
            json!({ "project": true, "source": "s1" }),
            "INVALID_ARGS",
            "exactly one",
        ),
        ("ctx_purge", json!({ "source": "s99" }), "NOT_FOUND", "s99"),
    ] {
        let error = world.err(tool, args.clone());
        assert!(error.starts_with(&format!("{code}: ")), "{tool} {args}: {error}");
        assert!(error.contains(word), "{tool} {args}: {error}");
    }
    assert_eq!(world.runs.started(), 0);
    // SE-8: zero is what some models send for a field they do not need.
    world.ok(
        "ctx_search",
        json!({ "queries": ["x"], "offset": 0, "after": "0", "source": null }),
    );
    world.ok(
        "ctx_search",
        json!({ "queries": [], "sort": "timeline", "offset": 0, "after": 0 }),
    );
}

#[test]
fn ex_3_a_short_output_comes_whole_after_the_status_line() {
    let world = World::new();
    let runner = &world.runs.fake;
    runner.push(FakeRunner::outcome(0, "one\ntwo\n", ""));
    assert_eq!(
        world.ok("ctx_execute", shell("x")),
        "exit 0 · 8 B · sandbox bwrap\none\ntwo\n"
    );
    runner.push(FakeRunner::outcome(0, "out", "warn\n"));
    assert_eq!(
        world.ok("ctx_execute", shell("x")),
        "exit 0 · 8 B · sandbox bwrap\nout\n[stderr]\nwarn\n"
    );
    runner.push(FakeRunner::outcome(0, "", ""));
    assert_eq!(
        world.ok("ctx_execute", shell("x")),
        "exit 0 · 0 B · sandbox bwrap\n"
    );
}

#[test]
fn ex_3_a_long_output_is_stored_first_and_the_named_calls_return_it_exactly() {
    let world = World::new();
    let output = lines(2_000);
    for (extra, size) in [(json!({}), output.len()), (json!({ "intent": "line 77" }), 6_000)] {
        let text = cm_core::text::prefix(&output, size);
        world.runs.fake.push(FakeRunner::outcome(0, text, ""));
        let reply = world.ok("ctx_execute", with(shell("make noise"), extra));
        assert!(reply.starts_with(&format!("exit 0 · {} B · sandbox bwrap\nline ", text.len())));
        assert!(reply.len() < REPLACE_TRIGGER + 1_024, "{}", reply.len());
        let read = named_call(&reply, "Read it in order: ", "ctx_search");
        assert_eq!(read_all(&world, "ctx_search", read), text);
        let search = named_call(&reply, "Search it: ", "ctx_search");
        world.ok("ctx_search", search);
    }
    // At 4 KB or less, an intent changes nothing.
    let text = cm_core::text::prefix(&output, REPLACE_TRIGGER);
    world.runs.fake.push(FakeRunner::outcome(0, text, ""));
    let reply = world.ok("ctx_execute", with(shell("x"), json!({ "intent": "line" })));
    assert!(reply.ends_with(text));
}

#[test]
fn replies_at_the_border_of_the_cap_lose_nothing() {
    let world = World::new();
    let sizes = [CAP - 600, CAP - 64, CAP - 32, CAP, CAP + 1];
    let texts = sizes.map(|size| "é".repeat(size / 2));
    for text in texts.into_iter().chain(["\n".repeat(CAP * 2)]) {
        world.runs.fake.push(FakeRunner::outcome(0, &text, ""));
        let reply = world.ok("ctx_execute", shell("x"));
        if !reply.ends_with(&text) {
            let read = named_call(&reply, "Read it in order: ", "ctx_search");
            assert_eq!(read_all(&world, "ctx_search", read), text);
        }
    }
}

#[test]
fn ex_4_ex_13_the_label_names_the_tool_the_summary_and_the_first_line() {
    let world = World::new();
    world.ok("ctx_execute", shell("#!/bin/sh\n\ncargo test --workspace\nls"));
    world.ok(
        "ctx_execute",
        with(shell("ls"), json!({ "summary": "list\nfiles SECRET" })),
    );
    let text = world.ok(
        "ctx_search",
        json!({ "queries": [""], "source": "ctx_execute: cargo test --workspace" }),
    );
    assert!(text.contains("cargo test"));
    world.ok(
        "ctx_search",
        json!({ "queries": [""], "source": "ctx_execute: list files [redacted:test] · ls" }),
    );
    // Nothing to find in an empty output, so it gets no source.
    world.runs.fake.push(FakeRunner::outcome(0, "\n", ""));
    world.ok("ctx_execute", shell("true"));
    assert!(
        world
            .err(
                "ctx_search",
                json!({ "queries": [""], "source": "ctx_execute: true" })
            )
            .contains("NOT_FOUND")
    );
}

#[test]
fn ex_5_exit_one_of_grep_is_an_answer() {
    let world = World::new();
    for (code, exit, stderr, error) in [
        ("grep x f", 1, "", false),
        ("grep x f", 1, "grep: f: No such file\n", true),
        ("grep x f", 2, "", true),
        ("cargo test", 1, "", true),
    ] {
        world.runs.fake.push(FakeRunner::outcome(exit, "", stderr));
        let reply = world.call("ctx_execute", shell(code));
        assert_eq!(reply.is_error, error, "{code} {exit} {stderr}");
        assert!(reply.blocks[0].starts_with(&format!("exit {exit} · ")));
    }
}

#[test]
fn ex_6_ex_14_a_stopped_run_keeps_its_output_and_does_not_start_again() {
    let world = World::new();
    for (exit, first, note) in [
        (ExitKind::Timeout, "exit timeout · 5 B", "not started again"),
        (ExitKind::OutputLimit, "exit output-limit · 5 B", "was stopped"),
        (ExitKind::Signal(9), "exit 137 (signal 9) · 5 B", ""),
    ] {
        world.runs.fake.push(outcome(exit, "some\n", ""));
        let reply = world.call("ctx_execute", with(shell("x"), json!({ "timeoutMs": 50 })));
        assert!(reply.is_error);
        let text = &reply.blocks[0];
        assert!(
            text.starts_with(first) && text.contains(note) && text.ends_with("some\n"),
            "{text}"
        );
    }
    let seen = world.runs.fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].request().timeout, Duration::from_millis(50));
}

#[test]
fn ex_2_file_and_source_reach_the_run() {
    let world = World::new();
    world.write("src/a.txt", "a");
    let stored = lines(3_000);
    put(&world, 1, "log", &stored);
    world.ok(
        "ctx_execute",
        with(shell("x"), json!({ "file": "src/a.txt", "source": "log" })),
    );
    let seen = world.runs.fake.seen.lock().unwrap();
    assert_eq!(seen[0].request().file, Some(world.root.join("src/a.txt")));
    assert_eq!(seen[0].request().source.as_deref(), Some(stored.as_str()));
}

#[test]
fn ex_11_a_refused_run_does_not_start() {
    let mut world = World::new();
    world.services.policy = Arc::new(FakePolicy {
        gate: GateVerdict::Deny {
            reason: "rm is denied by settings.json".into(),
        },
        ..FakePolicy::default()
    });
    assert_eq!(
        world.err("ctx_execute", shell("rm -rf x")),
        "DENIED: rm is denied by settings.json"
    );
    let reply = world.call(
        "ctx_batch",
        json!({ "commands": ["rm a", "rm b"], "queries": ["x"] }),
    );
    assert!(reply.is_error && reply.blocks[0].contains("DENIED: rm is denied"));
    assert_eq!(world.runs.started(), 0);
    // Our own reads follow the user's rules too.
    world.write("secrets.txt", "x");
    assert!(
        world
            .err("ctx_index", json!({ "path": "secrets.txt" }))
            .starts_with("DENIED: ")
    );
    assert!(
        world
            .err("ctx_index", json!({ "path": "." }))
            .contains("1 closed by the user's rules")
    );
    assert!(
        world
            .err("ctx_index", json!({ "url": "https://example.com" }))
            .starts_with("DENIED: ")
    );
}

#[test]
fn ex_12_remarks_of_the_run_are_shown_and_grants_are_passed_on() {
    let world = World::new();
    let mut result = FakeRunner::outcome(0, "done\n", "");
    result.notes = vec![
        "2 changed files were dropped: a.txt, b.txt".into(),
        "the network is off".into(),
    ];
    world.runs.fake.push(result);
    let reply = world.ok(
        "ctx_execute",
        with(shell("x"), json!({ "network": true, "write": true })),
    );
    assert_eq!(
        reply,
        "exit 0 · 5 B · sandbox bwrap\nnote: 2 changed files were dropped: a.txt, b.txt\nnote: the network is off\ndone\n"
    );
    let grant = world.runs.fake.seen.lock().unwrap()[0].grant();
    assert!(grant.network && grant.write);
}

#[test]
fn hk_12_secrets_are_replaced_before_they_are_stored_or_returned() {
    let world = World::new();
    world
        .runs
        .fake
        .push(FakeRunner::outcome(0, "key SECRET\n", "SECRET too"));
    let reply = world.ok("ctx_execute", shell("echo SECRET"));
    let batch = world.ok(
        "ctx_batch",
        json!({ "commands": ["echo SECRET"], "queries": ["echo"] }),
    );
    let index = world.ok(
        "ctx_index",
        json!({ "content": "my SECRET", "source": "SECRET label" }),
    );
    let all = world.ok(
        "ctx_search",
        json!({ "queries": ["key", "echo", "my"], "scope": "project" }),
    );
    let time = world.ok("ctx_search", json!({ "queries": [], "sort": "timeline" }));
    for text in [reply, batch, index, all, time] {
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains("[redacted:test]"), "{text}");
    }
}

#[test]
fn ex_8_a_background_job_returns_a_handle_and_stores_its_output() {
    let world = World::new();
    let mut client = world.serve();
    let args = with(
        shell("block"),
        json!({ "background": true, "summary": "long build" }),
    );
    for id in 0..8 {
        client.call(id, "ctx_execute", args.clone());
        let text = client.reply(id)["result"]["content"][0]["text"].to_string();
        assert!(text.contains("job job-") && text.contains("long build"), "{text}");
    }
    client.call(8, "ctx_execute", args);
    let text = client.reply(8)["result"]["content"][0]["text"].to_string();
    assert!(
        text.contains("INVALID_ARGS: 8 background jobs are running"),
        "{text}"
    );
    client.close_input();
    client.ended();

    let mut client = world.serve();
    client.call(
        1,
        "ctx_execute",
        with(shell("quick result"), json!({ "background": true })),
    );
    let reply = client.reply(1)["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let read = named_call(&reply, "Read it in order: ", "ctx_search");
    let text = loop {
        client.call(2, "ctx_search", read.clone());
        let result = client.reply(2)["result"].clone();
        if result["isError"] == false {
            break result["content"][1]["text"].as_str().unwrap().to_owned();
        }
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("is still running"), "{text}");
    };
    assert_eq!(text, "exit 0 · 13 B · sandbox bwrap\nquick result\n");
    let usage = world.store().usage(&world.ctx()).unwrap().session;
    let execute = usage.iter().find(|r| r.tool == "ctx_execute").unwrap();
    assert_eq!(execute.calls, 9, "a job is counted once, when it ends");
}

#[test]
fn ba_1_a_batch_runs_four_at_a_time_and_a_failure_stops_nothing() {
    let world = World::new();
    let mut commands: Vec<_> = (0..12).map(|i| format!("gather alpha{i}")).collect();
    commands[3] = "fail to start".into();
    let reply = world.ok(
        "ctx_batch",
        json!({ "commands": commands, "queries": ["alpha7", "nothing-here"] }),
    );
    assert_eq!(world.runs.active.lock().unwrap().1, 4);
    assert!(
        reply.contains("## alpha7\n[s") && reply.contains("\ngather alpha7\n"),
        "{reply}"
    );
    assert!(reply.contains("## nothing-here\nNo match"), "{reply}");
    // BA-3: one line per command, in order, with code, size and handle.
    let footer = &reply[reply.find("Commands: 12").unwrap()..];
    for (i, line) in footer.lines().skip(1).take(12).enumerate() {
        let status = if i == 3 {
            "NO_RUNTIME: ruby is not installed"
        } else {
            "exit 0 · "
        };
        assert!(line.starts_with(&format!("{}. {status}", i + 1)), "{line}");
        assert!(line.ends_with(&commands[i]), "{line}");
    }
    let ctxs = world.runs.ctxs.lock().unwrap();
    assert!(
        ctxs.iter()
            .all(|c| c.deadline == ctxs[0].deadline && c.deadline.is_some()),
        "one timeout"
    );
    drop(ctxs);
    let read = named_call(footer, "Read one output in order: ", "ctx_search");
    assert_eq!(read_all(&world, "ctx_search", read), "gather alpha0\n");
}

#[test]
fn ba_2_this_call_comes_first_then_the_session_and_a_chunk_comes_once() {
    let world = World::new();
    put(&world, 1, "older", "pear from before");
    let other = RequestCtx {
        session: SessionId::new("other"),
        ..world.ctx()
    };
    world.call_as(
        &other,
        "ctx_index",
        json!({ "content": "pear of another session" }),
    );
    let reply = world.ok(
        "ctx_batch",
        json!({ "commands": ["echo pear plum"], "queries": ["pear", "plum"] }),
    );
    let (first, second) = reply.split_once("## plum").unwrap();
    assert!(
        first.find("echo pear plum").unwrap() < first.find("pear from before").unwrap(),
        "{first}"
    );
    assert!(!reply.contains("another session"));
    let second = second.split("Commands:").next().unwrap();
    assert!(
        !second.contains("[s") && second.contains("1 more shown above"),
        "{second}"
    );
}

#[test]
fn ba_3_the_largest_batch_fits_into_one_reply() {
    let world = World::new();
    let commands: Vec<_> = (0..32)
        .map(|i| format!("word{i} {}", "long äöü ".repeat(900)))
        .collect();
    let queries: Vec<_> = (0..10)
        .map(|i| format!("word{i} {}", "q\"\\".repeat(90)))
        .collect();
    let reply = world.call("ctx_batch", json!({ "commands": commands, "queries": queries }));
    assert!(reply.blocks[0].contains("\n32. exit 0"));
    for i in 0..10 {
        assert!(reply.blocks[0].contains(&format!("## word{i} ")), "{i}");
    }
}

#[test]
fn se_10_pages_join_to_the_exact_text() {
    let world = World::new();
    for text in [
        "é".repeat(40_000),
        lines(1_500),
        "\r\n x \n\n".to_owned(),
        "a".repeat(15_360),
    ] {
        put(&world, 5, "doc", &text);
        let got = read_all(&world, "ctx_search", json!({ "queries": [""], "source": "doc" }));
        assert!(got == text, "{} of {} bytes", got.len(), text.len());
    }
}

#[test]
fn se_5_hits_name_their_source_and_more_continues_exactly() {
    let world = World::new();
    for i in 0..12 {
        put(
            &world,
            i,
            &format!("doc{i}"),
            &format!("apple {i}\n{}", "x".repeat(SNIPPET_MAX * 2)),
        );
    }
    let mut args = json!({ "queries": ["apple"] });
    let mut seen = Vec::new();
    loop {
        let reply = world.ok("ctx_search", args);
        for line in reply.lines().filter(|l| l.starts_with("[s")) {
            seen.push(
                line.split("] ")
                    .nth(1)
                    .unwrap()
                    .split(" › ")
                    .next()
                    .unwrap()
                    .to_owned(),
            );
        }
        if !reply.contains("More: ") {
            break;
        }
        args = named_call(&reply, "More: ", "ctx_search");
    }
    let want: Vec<_> = (0..12).rev().map(|i| format!("doc{i}")).collect();
    assert_eq!(seen, want, "each hit once");
    // A chunk that matches two queries is shown once.
    let reply = world.ok("ctx_search", json!({ "queries": ["apple 3", "doc apple"] }));
    let handles: Vec<_> = reply.lines().filter(|l| l.starts_with("[s")).collect();
    let mut unique = handles.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), handles.len(), "{reply}");
}

#[test]
fn se_5_ten_wide_queries_fit_into_one_reply() {
    let world = World::new();
    for i in 0..60 {
        let label = format!("{i} {}", "label ".repeat(60));
        put(
            &world,
            i,
            &label,
            &format!("w{} {}", i % 10, "wide text ".repeat(400)),
        );
    }
    let queries: Vec<_> = (0..10).map(|i| format!("w{i} {}", "\"".repeat(290))).collect();
    let reply = world.ok("ctx_search", json!({ "queries": queries }));
    for i in 0..10 {
        assert!(reply.contains(&format!("## w{i} ")), "{i}");
    }
    let next = named_call(&reply, "More: ", "ctx_search");
    let more = world.ok("ctx_search", next);
    assert!(more.contains("[s"), "a single query always gets on: {more}");
}

#[test]
fn se_6_no_hits_names_the_scope_and_one_source_gives_its_text() {
    let world = World::new();
    put(&world, 1, "a", "alpha");
    put(&world, 2, "b", "beta");
    let reply = world.ok("ctx_search", json!({ "queries": ["zzz"] }));
    assert!(
        reply.starts_with("No match in scope worktree: 2 sources searched."),
        "{reply}"
    );
    let wider = named_call(&reply, "Search all worktrees: ", "ctx_search");
    assert_eq!(wider, json!({ "queries": ["zzz"], "scope": "project" }));
    let reply = world.call("ctx_search", json!({ "queries": ["zzz"], "source": "b" }));
    assert!(reply.blocks[0].starts_with("No match for \"zzz\" here"));
    assert_eq!(reply.blocks[1], "beta");
}

/// A repository could bring a link to a private file and call it memory.
#[test]
fn se_7_memory_in_the_project_stays_in_the_project() {
    let mut world = World::new();
    world.write("memory/own.md", "# Own note\n");
    let private = world.env.home.join("private.txt");
    std::fs::create_dir_all(&world.env.home).unwrap();
    std::fs::write(&private, "# Private key\n").unwrap();
    std::os::unix::fs::symlink(&private, world.root.join("memory/link.md")).unwrap();
    // Memory needs the environment of a server.
    let timeline = |world: &World| {
        let mut client = world.serve();
        client.call(1, "ctx_search", json!({ "queries": [], "sort": "timeline" }));
        client.reply(1)["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let reply = timeline(&world);
    assert!(reply.contains("Own note"), "{reply}");
    assert!(!reply.contains("Private key"), "{reply}");

    world.services.policy = Arc::new(FakePolicy {
        gate: GateVerdict::Deny {
            reason: "a rule denies it".to_owned(),
        },
        ..FakePolicy::default()
    });
    let reply = timeline(&world);
    assert!(!reply.contains("Own note"), "{reply}");
}

#[test]
fn se_7_the_timeline_merges_and_pages_rows_of_equal_time() {
    let world = World::new();
    let memory = world.env.home.join("memory");
    std::fs::create_dir_all(&memory).unwrap();
    for name in ["a.md", "b.md"] {
        let file = std::fs::File::create(memory.join(name)).unwrap();
        std::io::Write::write_all(&mut &file, b"\n# Memory SECRET\n").unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_millis(5_000);
        file.set_modified(at).unwrap();
    }
    let filler = "long first line ".repeat(20);
    for i in 0..250 {
        put(
            &world,
            5_000 + i / 100,
            &format!("doc{i}"),
            &format!("{filler}{i}"),
        );
        journal(&world, 5_000, EventKind::Prompt, &format!("prompt {i}"));
    }
    let mut client = world.serve();
    let mut args = json!({ "queries": [], "sort": "timeline" });
    let (mut rows, mut pages) = (Vec::new(), 0);
    loop {
        client.call(pages, "ctx_search", args.clone());
        let reply = client.reply(pages)["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(reply.len() <= CAP);
        pages += 1;
        rows.extend(
            reply
                .lines()
                .filter(|l| l.starts_with("1970-01-01 "))
                .map(|l| l.split_whitespace().take(3).collect::<Vec<_>>().join(" ")),
        );
        if !reply.contains("More: ") {
            break;
        }
        args = named_call(&reply, "More: ", "ctx_search");
        assert!(args["after"].is_string());
    }
    assert!(pages > 2);
    assert_eq!(rows.len(), 502);
    let times: Vec<_> = rows.iter().map(|r| &r[..20]).collect();
    assert!(times.is_sorted());
    let mut unique = rows.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 502, "never lost or repeated");
    assert_eq!(rows.iter().filter(|r| r.contains("/memory/")).count(), 2);

    // Epoch milliseconds mean: strictly after that time. Queries narrow the rows.
    client.call(
        900,
        "ctx_search",
        json!({ "queries": [], "sort": "timeline", "after": 5_001 }),
    );
    let reply = client.reply(900)["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(reply.lines().filter(|l| l.starts_with("1970")).count(), 50);
    client.call(
        901,
        "ctx_search",
        json!({ "queries": ["Memory"], "sort": "timeline" }),
    );
    let reply = client.reply(901)["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(reply.lines().filter(|l| l.starts_with("1970")).count(), 2);
    assert!(reply.contains("| # Memory [redacted:test]"), "{reply}");
}

#[test]
fn se_9_decision_and_prompt_are_passed_to_the_store() {
    let world = World::new();
    journal(&world, 1, EventKind::Prompt, "use tabs");
    journal(&world, 2, EventKind::Decision, "spaces it is");
    let reply = world.ok(
        "ctx_search",
        json!({ "queries": [], "source": "decision", "sort": "timeline" }),
    );
    assert!(
        reply.contains("spaces it is") && !reply.contains("use tabs"),
        "{reply}"
    );
}

#[test]
fn ix_6_ix_7_handles_stay_and_labels_move() {
    let world = World::new();
    let first = world.ok(
        "ctx_index",
        json!({ "content": "# One\nold text", "source": "notes" }),
    );
    assert!(
        first.starts_with("Stored notes as s1: 14 B, 1 chunks."),
        "{first}"
    );
    let second = world.ok(
        "ctx_index",
        json!({ "content": "# One\nnew text", "source": "notes" }),
    );
    assert!(second.contains("as s2"));
    let read = |source: &str| {
        world
            .call("ctx_search", json!({ "queries": [""], "source": source }))
            .blocks[1]
            .clone()
    };
    assert_eq!(read("notes"), "# One\nnew text");
    assert_eq!(read("s1"), "# One\nold text");
    let same = world.ok(
        "ctx_index",
        json!({ "content": "# One\nnew text", "source": "notes" }),
    );
    assert!(same.contains("unchanged"), "{same}");
    let reserved = world.ok("ctx_index", json!({ "content": "x", "source": "decision" }));
    assert!(reserved.starts_with("Stored decision (user) as "), "{reserved}");
    // One journal row per call, for the state block.
    let rows = world.store().session_events(&SessionId::new("main")).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!((rows[0].kind, rows[0].key.as_str()), (EventKind::Index, "notes"));
    assert_eq!(rows[0].tool.as_deref(), Some("mcp__cm__ctx_index"));
}

#[test]
fn ix_1_a_folder_walk_respects_nested_ignore_files() {
    let world = World::new();
    for (path, text) in [
        (".gitignore", "*.log\n/build/\ndocs/**/tmp\n"),
        ("sub/.gitignore", "!keep.log\nlocal.txt\n"),
        ("a.md", "# kept a"),
        ("x.log", "dropped"),
        ("sub/keep.log", "kept log"),
        ("sub/other.log", "dropped"),
        ("sub/local.txt", "dropped"),
        ("build/out.txt", "dropped"),
        ("sub/build/out.txt", "kept, because the rule is anchored"),
        ("docs/tmp/t.txt", "dropped, ** matches zero directories"),
        ("docs/a/b/tmp/t.txt", "dropped"),
        (".github/ci.yml", "kept: hidden"),
        ("empty.txt", ""),
        ("image.bin", "a\0b"),
        (".git/config", "dropped"),
    ] {
        world.write(path, text);
    }
    let outside = world.root.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("o.txt"), "dropped outside").unwrap();
    std::os::unix::fs::symlink(&outside, world.root.join("link")).unwrap();
    std::os::unix::fs::symlink(outside.join("o.txt"), world.root.join("link.txt")).unwrap();
    let reply = world.ok("ctx_index", json!({ "path": "." }));
    assert!(reply.contains("Skipped: 1 binary."), "{reply}");
    let labels = |scope: &str| {
        let filter = Filter {
            scope: Scope::Project,
            ..Filter::default()
        };
        let rows = world.store().timeline(&world.ctx(), &filter, None, 100).unwrap();
        let mut labels: Vec<_> = rows
            .into_iter()
            .filter(|r| r.handle.starts_with('s') && r.label.starts_with(scope))
            .map(|r| r.label)
            .collect();
        labels.sort();
        labels
    };
    assert_eq!(
        labels(""),
        [
            ".github/ci.yml",
            ".gitignore",
            "a.md",
            "sub/.gitignore",
            "sub/build/out.txt",
            "sub/keep.log"
        ]
    );
    assert!(reply.starts_with("Stored 6 files of .: "), "{reply}");
    world.ok("ctx_index", json!({ "path": "sub", "source": "part" }));
    assert_eq!(
        labels("part"),
        ["part/.gitignore", "part/build/out.txt", "part/keep.log"]
    );
    assert!(
        world
            .err("ctx_index", json!({ "path": "link.txt" }))
            .starts_with("OUTSIDE_PROJECT")
    );
    assert!(
        world
            .err("ctx_index", json!({ "path": "image.bin" }))
            .contains("binary")
    );
}

#[test]
fn ix_4_pages_are_converted_by_their_type() {
    let mut world = World::new();
    let page = |url: &str, kind: &str, body: &[u8]| {
        let fetched = Fetched {
            url: url.to_owned(),
            content_type: kind.to_owned(),
            body: body.to_vec(),
        };
        (url.to_owned(), fetched)
    };
    let html = "<html><body><h1>Title</h1><p>Body <a href=\"next\">text</a></p></body></html>";
    world.services.fetcher = Arc::new(FakeFetcher(BTreeMap::from([
        page("https://a.test/doc", "text/html", html.as_bytes()),
        page("https://a.test/x.png", "image/png", b"\x89PNG\0\0"),
        page("https://a.test/blank", "text/html", b" "),
        page("https://a.test/data", "application/json", b"{\"a\":1}"),
    ])));
    let reply = world.ok("ctx_index", json!({ "url": "https://a.test/doc" }));
    assert!(reply.starts_with("Stored https://a.test/doc as s1: "), "{reply}");
    let read = named_call(&reply, "Read it in order: ", "ctx_search");
    assert_eq!(
        read_all(&world, "ctx_search", read),
        cm_fetch::html_to_markdown_at(html, "https://a.test/doc")
    );
    world.ok(
        "ctx_index",
        json!({ "url": "https://a.test/data", "source": "api" }),
    );
    world.ok("ctx_search", json!({ "queries": [""], "source": "api" }));
    for (url, word) in [("x.png", "image/png"), ("blank", "no text"), ("gone", "404")] {
        let error = world.err("ctx_index", json!({ "url": format!("https://a.test/{url}") }));
        assert!(error.starts_with("FETCH: ") && error.contains(word), "{error}");
    }
}

#[test]
fn re_1_the_state_block_and_whole_rows() {
    let world = World::new();
    let body = lines(1_200);
    let seq = journal(&world, 1, EventKind::Prompt, &body);
    let state = world.ok("ctx_resume", json!({ "session": "" }));
    let events = world.store().session_events(&SessionId::new("main")).unwrap();
    let block = cm_session::state_block(
        &events,
        &cm_core::policy::Weights::default(),
        "mcp__cm__ctx_resume",
        cm_core::consts::STATE_BUDGET,
    );
    assert!(block.is_empty() || state == block);
    assert_eq!(read_all(&world, "ctx_resume", json!({ "seq": seq })), body);
    assert!(
        world
            .err("ctx_resume", json!({ "seq": seq, "session": "other" }))
            .contains("NOT_FOUND")
    );
    assert!(
        world
            .err("ctx_resume", json!({ "seq": seq, "offset": 9_999_999 }))
            .contains("`offset`")
    );
    let split = body.find('ä').unwrap() + 1;
    assert!(
        world
            .err("ctx_resume", json!({ "seq": seq, "offset": split }))
            .contains("`offset`")
    );
    let question = journal(&world, 2, EventKind::Question, "[]");
    assert!(
        world
            .err("ctx_resume", json!({ "seq": question }))
            .contains("NOT_FOUND")
    );
    let unknown = RequestCtx {
        session: SessionId::default(),
        ..world.ctx()
    };
    let reply = world.call_as(&unknown, "ctx_resume", json!({}));
    assert!(reply.is_error && reply.blocks[0].contains("`session`"));
}

#[test]
fn st_1_bytes_produced_and_returned_are_recorded() {
    let world = World::new();
    assert_eq!(
        world.call("ctx_stats", json!({})).blocks[0],
        cm_session::stats_report(&world.store().usage(&world.ctx()).unwrap()),
        "ST-3: no calls yet"
    );
    let small = world.ok("ctx_execute", shell("hi"));
    let output = lines(3_000);
    world.runs.fake.push(FakeRunner::outcome(0, &output, ""));
    let large = world.ok("ctx_execute", shell("big"));
    let found = world.ok("ctx_search", json!({ "queries": ["line"] }));
    let usage = world.store().usage(&world.ctx()).unwrap().session;
    let row = |tool: &str| usage.iter().find(|r| r.tool == tool).unwrap().clone();
    let execute = row("ctx_execute");
    assert_eq!(execute.produced, (output.len() + "hi\n".len()) as u64);
    let returned = (small.len() + large.len()) as u64;
    assert!(
        (returned..returned + 128).contains(&execute.returned),
        "{} {returned}",
        execute.returned
    );
    assert_eq!(
        (row("ctx_search").produced, row("ctx_search").returned),
        (found.len() as u64, found.len() as u64)
    );
}

#[test]
fn dr_1_dr_3_doctor_keeps_every_failure_in_a_short_reply() {
    let mut world = World::new();
    let checks = |fails: usize, detail: &str| {
        let mut checks = vec![
            Check::pass("version", "0.1.0"),
            Check::warn("index", "empty | new"),
        ];
        checks.extend((0..fails).map(|_| Check::fail("sandbox", detail, format!("fix {detail}"))));
        checks
    };
    world.services.ops = Arc::new(FakeOps(checks(1, "no bwrap\nat all")));
    let reply = world.ok("ctx_doctor", json!({}));
    assert_eq!(
        reply,
        "| check | status | detail | fix |\n|---|---|---|---|\n| version | PASS | 0.1.0 |  |\n\
         | index | WARN | empty \\| new |  |\n| sandbox | FAIL | no bwrap at all | fix no bwrap at all |\n"
    );
    world.services.ops = Arc::new(FakeOps(checks(20, &"long detail ".repeat(40))));
    let reply = world.ok("ctx_doctor", json!({}));
    assert!(reply.len() <= REPORT_CAP, "{}", reply.len());
    assert_eq!(reply.matches("| sandbox | FAIL |").count(), 20);
    assert!(reply.contains("20 FAIL, 1 WARN, 1 PASS"));
    let whole = read_all(
        &world,
        "ctx_search",
        named_call(&reply, "Whole report: ", "ctx_search"),
    );
    assert_eq!(whole.matches(&"long detail ".repeat(39)).count(), 40);
}

#[test]
fn up_1_up_2_modes() {
    let world = World::new();
    let reply = world.call("ctx_upgrade", json!({}));
    assert!(reply.blocks[0].starts_with("upgrade: 0 changes") && !reply.stop_server);
    let reply = world.call(
        "ctx_upgrade",
        json!({ "mode": "uninstall", "confirmDelete": true }),
    );
    assert!(reply.blocks[0].starts_with("uninstall: ") && reply.stop_server);
}

#[test]
fn pu_1_purge_says_what_was_deleted() {
    let world = World::new();
    put(&world, 1, "a", "alpha");
    put(&world, 2, "b", "beta");
    journal(&world, 3, EventKind::Prompt, "hello");
    let reply = world.ok("ctx_purge", json!({ "source": "a" }));
    assert!(
        reply.starts_with("Deleted from s1 a: 1 stored texts, 0 journal rows"),
        "{reply}"
    );
    let reply = world.ok("ctx_purge", json!({ "session": "other" }));
    assert!(
        reply.starts_with("Deleted from session other: 0 stored texts"),
        "{reply}"
    );
    let reply = world.ok("ctx_purge", json!({ "session": "" }));
    assert!(
        reply.starts_with("Deleted from session main: 1 stored texts, 1 journal rows"),
        "{reply}"
    );
    put(&world, 4, "c", "gamma");
    let reply = world.ok("ctx_purge", json!({ "project": true }));
    assert!(
        reply.starts_with("Deleted from this project: 1 stored texts"),
        "{reply}"
    );
}

#[test]
fn all_rows_of_one_call_are_committed_together() {
    let mut world = World::new();
    let seen = world.watch();
    world.write("docs/a.md", "# a");
    world.write("docs/b.md", "# b");
    world.ok("ctx_execute", shell(&lines(1_000)));
    world.ok(
        "ctx_batch",
        json!({ "commands": ["a", "b", "c"], "queries": ["a"] }),
    );
    world.ok("ctx_index", json!({ "content": "text", "source": "x" }));
    world.ok("ctx_index", json!({ "path": "docs" }));
    world.ok("ctx_search", json!({ "queries": ["text"] }));
    let shape: Vec<_> = seen
        .commits
        .lock()
        .unwrap()
        .iter()
        .map(|b| {
            (
                b.usage[0].tool.clone(),
                b.sources.len(),
                b.events.len(),
                b.usage.len(),
            )
        })
        .collect();
    let row = |tool: &str, sources, events| (tool.to_owned(), sources, events, 1);
    assert_eq!(
        shape,
        [
            row("ctx_execute", 1, 1),
            row("ctx_batch", 3, 3),
            row("ctx_index", 1, 1),
            row("ctx_index", 2, 1),
            row("ctx_search", 0, 0),
        ]
    );
}

#[test]
fn ix_1_a_large_folder_is_committed_in_steps_and_counted_once() {
    let mut world = World::new();
    let seen = world.watch();
    for i in 0..7 {
        world.write(&format!("big/{i}.txt"), format!("{i} {}", "x".repeat(400_000)));
    }
    let reply = world.ok("ctx_index", json!({ "path": "big" }));
    assert!(reply.starts_with("Stored 7 files of big: 2800014 B"), "{reply}");
    let commits = seen.commits.lock().unwrap();
    let sizes: Vec<_> = commits.iter().map(|b| b.sources.len()).collect();
    assert_eq!(sizes, [3, 3, 1]);
    assert_eq!(
        commits
            .iter()
            .map(|b| b.usage.len() + b.events.len())
            .sum::<usize>(),
        2
    );
}

#[test]
fn se_3_a_corrected_word_is_named() {
    let mut world = World::new();
    world.watch();
    put(&world, 1, "a", "a typo");
    let reply = world.ok("ctx_search", json!({ "queries": ["tpyo"] }));
    assert!(
        reply.starts_with("`tpyo` is not indexed. Searched for `typo`.\n[s1 @0] a"),
        "{reply}"
    );
}

/// HK-10: a failed run leaves a journal row, so it stays an open error after a compaction.
#[test]
fn runs_are_journalled_with_their_exit_code() {
    let mut world = World::new();
    let runner = FakeRunner::default();
    runner.push(FakeRunner::outcome(2, "", "make: no rule\n"));
    world.services.runner = Arc::new(runner);
    world.call("ctx_execute", json!({ "language": "shell", "code": "make x" }));
    world.call("ctx_batch", json!({ "commands": ["true"], "queries": [] }));
    let rows = world.store().session_events(&world.ctx().session).unwrap();
    let seen: Vec<_> = rows
        .iter()
        .map(|e| (e.kind, e.key.as_str(), e.exit_code, e.ok, e.tool.as_deref()))
        .collect();
    assert_eq!(
        seen,
        [
            (EventKind::Command, "make x", Some(2), false, Some("ctx_execute")),
            (EventKind::Command, "true", Some(0), true, Some("ctx_batch")),
        ]
    );
}
