//! The MCP protocol and the life of the server: MC-1, MC-2, MC-6 to MC-9, LC-1 to LC-3.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::common::{BrokenStores, World};
use cm_core::adapter::Env;
use cm_core::fakes::FakeOps;
use cm_core::ops::Check;
use cm_core::store::{Scope, Store, Stores};
use cm_mcp::serve;
use serde_json::{Value, json};

fn stateless_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

#[test]
fn mc_2_every_handshake_version_is_served_and_an_unknown_one_gets_the_newest() {
    let world = World::new();
    let mut client = world.serve();
    for (id, (asked, answered)) in [
        ("2024-11-05", "2024-11-05"),
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-11-25"),
        ("2031-01-01", "2025-11-25"),
        ("2026-07-28", "2025-11-25"),
    ]
    .into_iter()
    .enumerate()
    {
        let params = json!({ "protocolVersion": asked, "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } });
        client.request(i64::try_from(id).unwrap(), "initialize", params);
        let reply = client.reply(id);
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["result"]["protocolVersion"], answered);
        assert_eq!(reply["result"]["capabilities"], json!({ "tools": {} }));
        assert_eq!(reply["result"]["serverInfo"]["name"], "context-mode-rs");
        assert!(reply["result"].get("resultType").is_none());
    }
    client.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    client.request(20, "ping", json!({}));
    assert_eq!(client.reply(20)["result"], json!({}));
}

#[test]
fn mc_2_both_protocol_styles_get_the_same_bytes() {
    let world = World::new();
    let mut client = world.serve();
    client.request(1, "initialize", json!({ "protocolVersion": "2025-06-18" }));
    let legacy = client.reply(1);
    client.request(2, "server/discover", json!({ "_meta": stateless_meta() }));
    let modern = client.reply(2)["result"].clone();
    assert_eq!(
        legacy["result"]["instructions"].to_string(),
        modern["instructions"].to_string()
    );
    assert_eq!(modern["resultType"], "complete");
    assert_eq!(modern["cacheScope"], "public");
    assert!(modern["ttlMs"].as_u64().unwrap() > 0);
    assert_eq!(modern["supportedVersions"][0], "2026-07-28");
    assert_eq!(modern["capabilities"], json!({ "tools": {} }));
    let info = &modern["_meta"]["io.modelcontextprotocol/serverInfo"];
    assert_eq!(info["name"], "context-mode-rs");

    let mut lists = Vec::new();
    let tools = cm_mcp::tool_list().to_string();
    for (id, params) in [
        (3, json!({})),
        (4, json!({ "_meta": stateless_meta() })),
        (5, json!({})),
    ] {
        client.request(id, "tools/list", params);
        let line = client.line();
        assert!(line.contains(&tools), "{line}");
        lists.push(serde_json::from_str::<Value>(&line).unwrap()["result"].clone());
    }
    assert!(lists[0].get("ttlMs").is_none());
    for key in ["resultType", "ttlMs", "cacheScope", "_meta"] {
        assert!(lists[1].get(key).is_some(), "{key}");
    }

    client.request(
        6,
        "tools/call",
        json!({ "name": "ctx_execute", "arguments": { "language": "shell", "code": "hi" }, "_meta": stateless_meta() }),
    );
    let result = &client.reply(6)["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["content"][0]["type"], "text");
    assert!(result["_meta"]["io.modelcontextprotocol/serverInfo"].is_object());
}

#[test]
fn mc_2_stateless_requests_must_name_a_version_we_serve() {
    let world = World::new();
    let mut client = world.serve();
    let mut meta = stateless_meta();
    meta["io.modelcontextprotocol/protocolVersion"] = "1900-01-01".into();
    client.request(1, "tools/list", json!({ "_meta": meta }));
    let error = client.reply(1)["error"].clone();
    assert_eq!(error["code"], -32_022);
    assert_eq!(error["data"]["requested"], "1900-01-01");
    assert!(
        error["data"]["supported"]
            .as_array()
            .unwrap()
            .contains(&"2026-07-28".into())
    );
    meta = stateless_meta();
    meta.as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    client.request(2, "server/discover", json!({ "_meta": meta }));
    assert_eq!(client.reply(2)["error"]["code"], -32_602);
    client.request(3, "initialize", json!({ "_meta": stateless_meta() }));
    assert_eq!(client.reply(3)["error"]["code"], -32_601);
}

#[test]
fn mc_1_malformed_input_gets_json_rpc_errors_and_the_server_goes_on() {
    let world = World::new();
    let mut client = world.serve();
    for (line, id, code) in [
        (&b"{nope"[..], Value::Null, -32_700),
        (b"\xff\xfe", Value::Null, -32_700),
        (b"[]", Value::Null, -32_600),
        (b"42", Value::Null, -32_600),
        (br#"{"jsonrpc":"2.0","id":7}"#, 7.into(), -32_600),
        (
            br#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
            Value::Null,
            -32_600,
        ),
        (
            br#"{"jsonrpc":"2.0","id":"a","method":"nope"}"#,
            "a".into(),
            -32_601,
        ),
        (
            br#"{"jsonrpc":"2.0","id":8,"method":"tools/call"}"#,
            8.into(),
            -32_602,
        ),
    ] {
        client.raw(line);
        let reply = client.recv();
        assert_eq!(reply["error"]["code"], code, "{}", String::from_utf8_lossy(line));
        assert_eq!(reply["id"], id);
    }
    client.raw(&vec![b'['; 100_000]);
    assert_eq!(client.recv()["error"]["code"], -32_700, "deep nesting");
    // No answer to blank lines, unknown notifications and responses.
    client.raw(b"  \r");
    client.raw(br#"{"jsonrpc":"2.0","method":"notifications/other"}"#);
    client.raw(br#"{"jsonrpc":"2.0","id":9,"result":{}}"#);
    // A batch of a 2025-03-26 client.
    client.raw(br#"[{"jsonrpc":"2.0","id":10,"method":"ping"},{"jsonrpc":"2.0","id":11,"method":"ping"}]"#);
    assert_eq!(client.recv()["id"], 10);
    assert_eq!(client.recv()["id"], 11);
}

#[test]
fn mc_6_tool_errors_are_results() {
    let world = World::new();
    let mut client = world.serve();
    client.call(1, "nope", json!({}));
    client.call(2, "ctx_search", json!({ "queries": ["x"], "foo": 1 }));
    for (id, text) in [(1, "UNKNOWN_TOOL: no tool `nope`"), (2, "UNKNOWN_FIELD: `foo`")] {
        let result = &client.reply(id)["result"];
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"].as_str().unwrap().starts_with(text));
    }
}

#[test]
fn lc_3_initialize_is_answered_before_anything_is_opened() {
    let mut world = World::new();
    world.services.stores = Arc::new(BrokenStores);
    world.env = Env {
        cwd: "/does/not/exist".into(),
        ..world.env
    };
    let mut client = world.serve();
    client.request(1, "initialize", json!({ "protocolVersion": "2025-11-25" }));
    assert!(client.reply(1)["result"].is_object());
    client.request(2, "tools/list", json!({}));
    assert!(client.reply(2)["result"].is_object());
    assert_eq!(world.runs.started(), 0);
    // EX-9: no directory, one line. Doctor still has an answer.
    client.call(3, "ctx_execute", json!({ "language": "shell", "code": "ls" }));
    let reply = client.reply(3)["result"].clone();
    let text = reply["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("NO_PROJECT: working directory /does/not/exist"),
        "{text}"
    );
    assert_eq!(text.lines().count(), 1);
    client.call(4, "ctx_doctor", json!({}));
    let reply = client.reply(4)["result"].clone();
    assert_eq!(reply["isError"], false);
    assert!(
        reply["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("| project | FAIL |")
    );
}

#[test]
fn mc_9_a_store_that_does_not_open_is_explained_by_doctor() {
    let mut world = World::new();
    world.services.stores = Arc::new(BrokenStores);
    world.services.ops = Arc::new(FakeOps(vec![Check::pass("version", "0.1.0")]));
    let mut client = world.serve();
    client.call(1, "ctx_search", json!({ "queries": ["x"] }));
    let text = client.reply(1)["result"]["content"][0]["text"].to_string();
    assert!(text.contains("DB_CORRUPT: the file is not a database"), "{text}");
    client.call(2, "ctx_doctor", json!({}));
    let text = client.reply(2)["result"]["content"][0]["text"].to_string();
    assert!(text.contains("| store | FAIL |") && text.contains("DB_CORRUPT") && text.contains("--fix"));
    // A run still works, and the reply says that nothing was stored.
    client.call(3, "ctx_execute", json!({ "language": "shell", "code": "hi" }));
    let text = client.reply(3)["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.starts_with("exit 0 · 3 B · sandbox bwrap\nnote: the output was not stored. DB_CORRUPT"));
    assert!(text.ends_with("\nhi\n"), "{text}");
    // Too long to show and not stored: the reply admits it, keeps both ends and is an error.
    let code = format!("first {} last", "x".repeat(40_000));
    client.call(4, "ctx_execute", json!({ "language": "shell", "code": code }));
    let result = client.reply(4)["result"].clone();
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(result["isError"], true);
    assert!(text.len() <= crate::common::CAP && text.contains("\nfirst x") && text.ends_with("x last\n"));
    client.call(
        5,
        "ctx_batch",
        json!({ "commands": ["one", "two"], "queries": ["x"] }),
    );
    let result = client.reply(5)["result"].clone();
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        result["isError"] == true && text.contains("## 2\ntwo\n"),
        "{text}"
    );
}

#[test]
fn ex_9_stored_text_stays_readable_after_the_worktree_was_deleted() {
    let world = World::new();
    let mut client = world.serve();
    client.call(
        1,
        "ctx_index",
        json!({ "content": "alpha beta", "source": "notes" }),
    );
    assert_eq!(client.reply(1)["result"]["isError"], false);
    std::fs::remove_dir_all(&world.root).unwrap();
    client.call(2, "ctx_search", json!({ "queries": ["alpha"] }));
    assert_eq!(client.reply(2)["result"]["isError"], false);
    client.call(3, "ctx_execute", json!({ "language": "shell", "code": "ls" }));
    let reply = client.reply(3)["result"].clone();
    assert!(
        reply["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("NO_PROJECT: ")
    );
}

#[test]
fn thirty_two_parallel_requests_each_get_one_whole_reply() {
    let world = World::new();
    let mut client = world.serve();
    for id in 0..40 {
        client.call(
            id,
            "ctx_execute",
            json!({ "language": "shell", "code": format!("gather run{id}") }),
        );
    }
    let mut seen = Vec::new();
    for _ in 0..40 {
        let reply = client.recv();
        let id = reply["id"].as_i64().unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.ends_with(&format!("gather run{id}\n")), "{text}");
        seen.push(id);
    }
    seen.sort_unstable();
    assert_eq!(seen, (0..40).collect::<Vec<_>>());
    let most = world.runs.active.lock().unwrap().1;
    assert!((4..=32).contains(&most), "{most}");
    assert!(client.silent_for(Duration::from_millis(30)));
}

#[test]
fn mc_7_cancel_under_load_stops_the_run_and_sends_nothing() {
    let world = World::new();
    let mut client = world.serve();
    // 31 blocked runs and one free worker, with more calls waiting behind it.
    for id in 0..31 {
        client.call(id, "ctx_execute", json!({ "language": "shell", "code": "block" }));
    }
    world.runs.wait_started(31);
    for id in 100..120 {
        client.call(id, "ctx_execute", json!({ "language": "shell", "code": "hi" }));
    }
    for id in 100..120 {
        assert!(client.reply(id)["result"].is_object());
    }
    let before = Instant::now();
    for id in 0..31 {
        client.send(
            &json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id } }),
        );
    }
    while world.runs.active.lock().unwrap().0 > 0 {
        assert!(before.elapsed() < Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(client.silent_for(Duration::from_millis(50)));
    client.request(200, "ping", json!({}));
    assert_eq!(client.recv()["id"], 200);
    assert_eq!(world.runs.started(), 31 + 20, "EX-14: nothing ran twice");
}

#[test]
fn an_open_id_cannot_be_used_twice() {
    let world = World::new();
    let mut client = world.serve();
    client.call(1, "ctx_execute", json!({ "language": "shell", "code": "block" }));
    world.runs.wait_started(1);
    client.call(1, "ctx_execute", json!({ "language": "shell", "code": "hi" }));
    assert_eq!(client.reply(1)["error"]["code"], -32_600);
    assert_eq!(world.runs.started(), 1);
}

#[test]
fn lc_1_the_end_of_input_stops_running_calls_and_jobs() {
    let world = World::new();
    let mut client = world.serve();
    client.call(1, "ctx_execute", json!({ "language": "shell", "code": "block" }));
    client.call(
        2,
        "ctx_execute",
        json!({ "language": "shell", "code": "block job", "background": true }),
    );
    let reply = client.reply(2)["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    world.runs.wait_started(2);
    let closed = client.close_input();
    let ended = client.ended();
    assert!(ended - closed < Duration::from_secs(2), "{:?}", ended - closed);
    assert_eq!(world.runs.active.lock().unwrap().0, 0);
    // EX-8: what the job printed is kept.
    let handle = reply.lines().next().unwrap().strip_prefix("job ").unwrap();
    let text = world.ok("ctx_search", json!({ "queries": [""], "source": handle }));
    assert!(
        text.contains("exit cancelled") && text.contains("partial output"),
        "{text}"
    );
}

#[test]
fn lc_1_requests_followed_by_the_end_of_input_are_still_answered() {
    let world = World::new();
    let mut client = world.serve();
    client.request(1, "initialize", json!({}));
    client.call(2, "ctx_execute", json!({ "language": "shell", "code": "hi" }));
    let closed = client.close_input();
    assert!(client.reply(1)["result"].is_object());
    assert_eq!(client.reply(2)["result"]["isError"], false);
    assert!(client.ended() - closed < Duration::from_secs(1));
}

#[test]
fn a_closed_output_ends_the_server() {
    let world = World::new();
    let (read, mut write) = std::io::pipe().unwrap();
    let (output, to_client) = std::io::pipe().unwrap();
    drop(output);
    std::io::Write::write_all(
        &mut write,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
    )
    .unwrap();
    serve(
        world.services.clone(),
        &world.env,
        None,
        std::io::BufReader::new(read),
        to_client,
    )
    .unwrap();
    drop(write);
}

#[test]
fn up_2_uninstall_answers_first_and_then_ends_the_server() {
    let world = World::new();
    let mut client = world.serve();
    client.call(1, "ctx_upgrade", json!({ "mode": "uninstall" }));
    let text = client.reply(1)["result"]["content"][0]["text"].to_string();
    assert!(text.contains("This server ends now."), "{text}");
    client.ended();
}

#[test]
fn the_context_comes_from_the_host_and_not_from_arguments() {
    let world = World::new();
    let other = world.root.parent().unwrap().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let mut client = world.serve();
    let run = |client: &mut crate::common::Client, id: i64, meta: Value| {
        let params = json!({ "name": "ctx_execute", "arguments": { "language": "shell", "code": "hi" }, "_meta": meta });
        client.request(id, "tools/call", params);
        client.reply(id);
        let ctx = world.runs.ctxs.lock().unwrap().last().unwrap().clone();
        (ctx.session.to_string(), ctx.call_id)
    };
    let session = |s: &str| s.to_owned();
    assert_eq!(run(&mut client, 1, json!({})), (session("main"), None));
    let meta = json!({ "claudecode/toolUseId": "toolu_1" });
    assert_eq!(
        run(&mut client, 2, meta),
        (session("main"), Some(session("toolu_1")))
    );
    let meta = json!({ "x-codex-turn-metadata": { "session_id": "codex-1" }, "threadId": "thread" });
    assert_eq!(run(&mut client, 3, meta), (session("codex-1"), None));
    // The session stays current for calls that do not name one.
    assert_eq!(run(&mut client, 4, json!({})), (session("codex-1"), None));
    assert_eq!(
        run(&mut client, 5, json!({ "threadId": "t2" })),
        (session("t2"), None)
    );
    for field in ["session", "cwd", "agent"] {
        client.call(
            9,
            "ctx_execute",
            json!({ "language": "shell", "code": "x", field: "y" }),
        );
        let text = client.reply(9)["result"]["content"][0]["text"].to_string();
        assert!(text.contains("UNKNOWN_FIELD"), "{text}");
    }

    let (read, mut write) = std::io::pipe().unwrap();
    let line = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ctx_execute","arguments":{"language":"shell","code":"hi"}}}"#;
    std::io::Write::write_all(&mut write, format!("{line}\n").as_bytes()).unwrap();
    drop(write);
    let input = std::io::BufReader::new(read);
    serve(
        world.services.clone(),
        &world.env,
        Some(&other),
        input,
        std::io::sink(),
    )
    .unwrap();
    assert_eq!(
        world.runs.ctxs.lock().unwrap().last().unwrap().project.worktree,
        other
    );
}

#[test]
fn st_3_a_repeated_report_of_one_call_counts_once() {
    let world = World::new();
    let mut client = world.serve();
    for (id, call) in [(1, "a"), (2, "a"), (3, "b")] {
        let params = json!({
            "name": "ctx_execute",
            "arguments": { "language": "shell", "code": "hi" },
            "_meta": { "claudecode/toolUseId": call },
        });
        client.request(id, "tools/call", params);
        client.reply(id);
    }
    client.call(4, "ctx_stats", json!({}));
    let shown = client.reply(4)["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let usage = world.store().usage(&world.ctx()).unwrap();
    assert_eq!(usage.session[0].calls, 2);
    assert_eq!(shown, cm_session::stats_report(&usage));
    let page = world.stores.open(&world.project()).unwrap();
    let filter = cm_core::store::Filter {
        scope: Scope::Session,
        ..Default::default()
    };
    assert_eq!(
        page.search(&world.ctx(), "hi", &filter, 0, 5).unwrap().searched,
        1
    );
}

#[test]
fn waiting_text_is_indexed_after_the_reply_and_stores_are_closed_at_the_end() {
    let mut world = World::new();
    let seen = world.watch();
    let mut client = world.serve();
    client.call(1, "ctx_stats", json!({}));
    client.reply(1);
    seen.pending.store(5 << 20, Ordering::SeqCst);
    client.call(2, "ctx_index", json!({ "content": "text" }));
    client.reply(2);
    let until = Instant::now() + Duration::from_secs(5);
    while seen.pending.load(Ordering::SeqCst) > 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!seen.closed.load(Ordering::SeqCst));
    client.close_input();
    client.ended();
    assert!(seen.closed.load(Ordering::SeqCst));
}
