//! The bridge protocol, `docs/bridge.md`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::common::{Client, World, verdict};
use cm_core::Error;
use cm_core::consts::TOOLS;
use cm_core::event::{HookEffects, Payload, Verdict};
use cm_mcp::HookHandler;
use serde_json::{Value, json};

fn quiet() -> HookHandler {
    Box::new(|_, _, _| Ok(HookEffects::default()))
}

fn event(client: &mut Client, id: i64, name: &str, world: &World, session: &str, payload: Value) {
    client.send(&json!({
        "v": 1, "id": id, "type": "event", "name": name, "cwd": world.root, "session": session, "payload": payload,
    }));
}

fn call(client: &mut Client, id: i64, cwd: &std::path::Path, session: &str, code: &str) {
    client.send(&json!({
        "v": 1, "id": id, "type": "call", "tool": "ctx_execute", "cwd": cwd, "session": session,
        "callId": format!("c{id}"), "args": { "language": "shell", "code": code },
    }));
}

#[test]
fn hello_gives_the_tools_and_refuses_another_version() {
    let world = World::new();
    let mut client = world.bridge(quiet());
    client.send(&json!({ "v": 1, "id": 1, "type": "hello", "host": "pi", "hostVersion": "1.10.0" }));
    let reply = client.reply(1);
    assert_eq!((&reply["v"], &reply["ok"]), (&json!(1), &json!(true)));
    assert!(reply["instructions"].as_str().unwrap().contains("ctx_execute"));
    let tools = reply["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, TOOLS);
    assert_eq!(tools[0]["inputSchema"], cm_mcp::tool_list()[0]["inputSchema"]);
    client.send(&json!({ "v": 2, "id": 2, "type": "hello" }));
    let reply = client.reply(2);
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("needs `v` 1"));
    client.raw(b"{nope");
    assert_eq!(client.recv()["ok"], false);
    client.send(&json!({ "v": 1, "id": 3, "type": "dance" }));
    assert!(client.reply(3)["error"].as_str().unwrap().contains("dance"));
    client.send(&json!({ "v": 1, "id": 4, "type": "bye" }));
    assert_eq!(client.reply(4)["ok"], true);
    client.ended();
}

#[test]
fn events_go_on_while_a_call_is_blocked_and_cancel_gives_the_one_reply() {
    let world = World::new();
    let mut client = world.bridge(Box::new(|_, _, event| {
        Ok(match &event.payload {
            Payload::Prompt { text } => HookEffects {
                inject: Some(format!("{}: {text}", event.session)),
                ..HookEffects::default()
            },
            _ => HookEffects::default(),
        })
    }));
    call(&mut client, 1, &world.root, "a", "block");
    world.runs.wait_started(1);
    for id in 2..10 {
        event(&mut client, id, "prompt", &world, "a", json!({ "text": id }));
        event(
            &mut client,
            id + 100,
            "prompt",
            &world,
            "b",
            json!({ "text": "hello" }),
        );
    }
    for id in 2..10 {
        let reply = client.reply(id);
        assert_eq!(reply["effects"]["verdict"], "continue");
        assert!(reply["effects"]["inject"].as_str().unwrap().starts_with("a: "));
        assert_eq!(client.reply(id + 100)["effects"]["inject"], "b: hello");
    }
    client.send(&json!({ "v": 1, "type": "cancel", "id": 1 }));
    client.send(&json!({ "v": 1, "type": "cancel", "id": 77 }));
    let reply = client.recv();
    assert_eq!(
        reply,
        json!({ "v": 1, "id": 1, "ok": false, "error": "CANCELLED: the call was cancelled" })
    );
    assert!(client.silent_for(Duration::from_millis(30)));
}

#[test]
fn each_message_has_its_own_directory_and_session() {
    let world = World::new();
    let other = world.root.parent().unwrap().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let mut client = world.bridge(quiet());
    call(&mut client, 1, &world.root, "a", "alpha one");
    call(&mut client, 2, &other, "b", "beta two");
    for id in [1, 2] {
        let reply = client.reply(id);
        assert_eq!((&reply["ok"], &reply["isError"]), (&json!(true), &json!(false)));
        assert!(reply["blocks"][0].as_str().unwrap().starts_with("exit 0 · "));
    }
    let mut seen: Vec<_> = world
        .runs
        .ctxs
        .lock()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c.call_id.clone().unwrap(),
                c.session.to_string(),
                c.project.worktree.clone(),
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("c1".to_owned(), "a".to_owned(), world.root.clone()),
            ("c2".to_owned(), "b".to_owned(), other.clone()),
        ]
    );
    let search = |client: &mut Client, id: i64, cwd: &std::path::Path| {
        client.send(&json!({
            "v": 1, "id": id, "type": "call", "tool": "ctx_search", "cwd": cwd, "session": "a",
            "args": { "queries": ["alpha"] },
        }));
        client.reply(id)["blocks"][0].as_str().unwrap().to_owned()
    };
    assert!(search(&mut client, 3, &world.root).contains("alpha one"));
    assert!(search(&mut client, 4, &other).starts_with("No match"));
    // SQ-3: a missing directory is reported and not guessed.
    client.send(&json!({ "v": 1, "id": 5, "type": "call", "tool": "ctx_stats", "args": {} }));
    let reply = client.reply(5);
    assert_eq!(reply["isError"], true);
    assert!(reply["blocks"][0].as_str().unwrap().starts_with("NO_PROJECT: "));
}

#[test]
fn events_of_one_session_keep_their_order() {
    let world = World::new();
    let running = Arc::new(AtomicUsize::new(0));
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (seen, busy) = (order.clone(), running.clone());
    let mut client = world.bridge(Box::new(move |_, _, event| {
        assert_eq!(busy.fetch_add(1, Ordering::SeqCst), 0, "one at a time");
        std::thread::sleep(Duration::from_micros(300));
        if let Payload::Prompt { text } = &event.payload {
            seen.lock().unwrap().push(text.parse::<i64>().unwrap());
        }
        busy.fetch_sub(1, Ordering::SeqCst);
        Ok(HookEffects::default())
    }));
    for id in 0..50 {
        event(
            &mut client,
            id,
            "prompt",
            &world,
            "a",
            json!({ "text": id.to_string() }),
        );
    }
    for id in 0..50 {
        assert_eq!(client.recv()["id"], id);
    }
    assert!(order.lock().unwrap().is_sorted());
}

#[test]
fn verdicts_are_lowered_to_what_the_host_can_do() {
    let world = World::new();
    let hook: HookHandler = Box::new(|_, _, event| match &event.payload {
        Payload::PreTool { call } => Ok(match call.input["want"].as_str().unwrap() {
            "deny" => verdict(Verdict::Deny { reason: "r".into() }),
            "ask" => verdict(Verdict::Ask { reason: "r".into() }),
            "rewrite" => verdict(Verdict::Rewrite { input: json!({}) }),
            _ => return Err(Error::internal("boom")),
        }),
        _ => Ok(HookEffects {
            verdict: Verdict::Replace { text: "short".into() },
            inject: Some("more".into()),
        }),
    });
    let mut client = world.bridge(hook);
    for (id, name, want, effects) in [
        (
            1,
            "tool_call",
            "deny",
            json!({ "verdict": "deny", "reason": "r" }),
        ),
        // The fake host has no channel for `ask` and `rewrite`.
        (2, "tool_call", "ask", json!({ "verdict": "deny", "reason": "r" })),
        (3, "tool_call", "rewrite", json!({ "verdict": "continue" })),
        // HK-1: a failure in the hook, an event that does not decode and an unknown event let the host continue.
        (4, "tool_call", "fail", json!({ "verdict": "continue" })),
        (5, "broken", "", json!({ "verdict": "continue" })),
        (6, "unknown", "", json!({ "verdict": "continue" })),
        (
            7,
            "tool_result",
            "",
            json!({ "verdict": "replace", "text": "short", "inject": "more" }),
        ),
    ] {
        event(&mut client, id, name, &world, "a", json!({ "want": want }));
        assert_eq!(
            client.reply(id),
            json!({ "v": 1, "id": id, "ok": true, "effects": effects })
        );
    }
}

#[test]
fn the_end_of_input_stops_calls_within_two_seconds() {
    let world = World::new();
    let mut client = world.bridge(quiet());
    call(&mut client, 1, &world.root, "a", "block");
    world.runs.wait_started(1);
    let closed = client.close_input();
    assert_eq!(client.reply(1)["error"], "CANCELLED: the call was cancelled");
    assert!(client.ended() - closed < Duration::from_secs(2));
}
