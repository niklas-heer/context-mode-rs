//! GP11: doctor, upgrade, uninstall and purge.

use std::io::{Seek, SeekFrom, Write};
use std::time::Duration;

use serde_json::{Value, json};
use tests_e2e::doctor::{self, Status};
use tests_e2e::installed::{parse_jsonc, scan};
use tests_e2e::world::{files_below, snapshot, write};
use tests_e2e::{Event, Mcp, Session, Source, Tool, World, agents, cli, text};

use crate::gp01_install::set_up;

const AGENT: &str = "claude-code";

// DR-1, DR-2
#[test]
fn the_doctor_covers_every_area() {
    let world = World::new();
    set_up(&world, AGENT);
    let mut session = Session::new(&world, AGENT, "s");
    session.say("hello");
    let report = doctor::report(session.server());
    for words in [
        &["version"][..],
        &["sandbox"],
        &["config"],
        &["hook"],
        &["journal"],
        &["project"],
        &["integrity"],
        &["schema"],
        &["index"],
        &["policy"],
        &["runtime"],
    ] {
        report.row(words);
    }
    assert!(report.rows.len() >= 10, "{}", report.text);
    assert_eq!(
        report.count(Status::Fail),
        0,
        "a fresh installation has no failure:\n{}",
        report.text
    );
    assert!(
        report.text.contains(" ms"),
        "the round trip of the hook has a time:\n{}",
        report.text
    );
    assert!(
        report.text.contains(world.project.to_str().unwrap()),
        "{}",
        report.text
    );
}

// DR-1, SB-10: the command gives the same table
#[test]
fn the_doctor_command_prints_the_table() {
    let world = World::new();
    for host in agents::ALL {
        set_up(&world, host.id());
        let output = world.run(&cli::doctor(host.id()));
        let report = doctor::Report::parse(&output.out());
        assert!(
            report.rows.len() >= 10,
            "{}: {} {}",
            host.id(),
            output.out(),
            output.err()
        );
        assert!(
            output.out().to_lowercase().contains(host.id()),
            "{}: {}",
            host.id(),
            output.out()
        );
    }
}

// DR-1, DR-2
#[test]
fn a_missing_registration_has_a_cause_and_a_fix() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let report = doctor::report(&mut server);
    let row = report.row(&["hook"]);
    assert_ne!(row.status, Status::Pass, "{}", report.text);
    assert!(
        report.text.contains("setup"),
        "the fix is a command: {}",
        report.text
    );
}

// DR-2, UP-1
#[test]
fn a_moved_binary_is_noticed() {
    let world = World::new();
    let installed = set_up(&world, AGENT);
    let ours = tests_e2e::binary::path().to_str().unwrap();
    for hook in &installed.hooks {
        let text = std::fs::read_to_string(&hook.file).unwrap();
        std::fs::write(&hook.file, text.replace(ours, "/opt/removed/context-mode-rs")).unwrap();
    }
    let report = doctor::report(&mut Mcp::start(&world, AGENT));
    assert_ne!(report.row(&["| hooks"]).status, Status::Pass, "{}", report.text);
}

// DR-2
#[test]
fn a_double_registration_is_found() {
    let world = World::new();
    set_up(&world, AGENT);
    let clean = doctor::report(&mut Mcp::start(&world, AGENT));
    let file = world.home.join(".claude/settings.json");
    let mut settings: Value = parse_jsonc(&std::fs::read_to_string(&file).unwrap()).unwrap();
    // The original project next to ours, as its users have it.
    let theirs = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "context-mode hook claude-code pretooluse"}]});
    settings["hooks"]["PreToolUse"]
        .as_array_mut()
        .unwrap()
        .push(theirs);
    std::fs::write(&file, settings.to_string()).unwrap();
    let report = doctor::report(&mut Mcp::start(&world, AGENT));
    let not_pass = |r: &doctor::Report| r.rows.len() - r.count(Status::Pass);
    assert!(not_pass(&report) > not_pass(&clean), "{}", report.text);
}

// DR-3
#[test]
fn an_empty_index_is_a_warning() {
    let world = World::new();
    let report = doctor::report(&mut Mcp::start(&world, AGENT));
    let row = report.row(&["index"]);
    assert_eq!(row.status, Status::Warn, "{}", row.text);
}

// DR-3
#[test]
fn the_reply_of_the_doctor_is_bounded() {
    let world = World::new();
    write(&world.data.join("projects"), "in the way");
    world.home_file(".claude/settings.json", "{ broken");
    let mut server = Mcp::start(&world, AGENT);
    let reply = server.call("ctx_doctor", json!({})).ok();
    assert!(reply.bytes() <= 4_096, "{} B", reply.bytes());
    assert!(
        doctor::Report::parse(&reply.text()).count(Status::Fail) >= 1,
        "{}",
        reply.text()
    );
}

// DR-2
#[test]
fn a_hook_is_seen_after_it_ran() {
    let world = World::new();
    set_up(&world, AGENT);
    let before = doctor::report(&mut Mcp::start(&world, AGENT));
    let mut session = Session::new(&world, AGENT, "s");
    session.fire(&Event::Start(Source::Startup));
    session.say("hello");
    let after = doctor::report(&mut Mcp::start(&world, AGENT));
    assert_eq!(before.row(&["hook-seen"]).status, Status::Warn, "{}", before.text);
    assert_eq!(after.row(&["hook-seen"]).status, Status::Pass, "{}", after.text);
}

// SQ-5: the schema version is the `user_version` in bytes 60 to 63 of an SQLite file
#[test]
fn a_store_from_the_future_is_refused_clearly() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("a", "b");
    assert!(server.finish().is_some());
    let path = world.only_store().join("context.db");
    let bytes = std::fs::read(&path).unwrap();
    assert_ne!(
        bytes[60..64],
        [0; 4],
        "the schema version is not in user_version, so this test must change"
    );
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(60)).unwrap();
    file.write_all(&9_999_u32.to_be_bytes()).unwrap();
    drop(file);
    let mut server = Mcp::start(&world, AGENT);
    server
        .call("ctx_search", json!({"queries": ["b"]}))
        .error_code("DB_NEWER");
    let report = doctor::report(&mut server);
    assert_eq!(report.row(&["schema"]).status, Status::Fail, "{}", report.text);
    Session::new(&world, AGENT, "s")
        .before(Tool::shell("ls"))
        .nothing();
}

/// Changes the timeout of each of our hooks to 77.
fn set_timeouts(world: &World) -> usize {
    let mut changed = 0;
    for hook in scan(&world.home).hooks {
        let Some(old) = hook.timeout else { continue };
        let text = std::fs::read_to_string(&hook.file).unwrap();
        let mut new = text;
        for key in ["timeout", "timeoutSec"] {
            new = new
                .replace(&format!("\"{key}\":{old}"), &format!("\"{key}\":77"))
                .replace(&format!("\"{key}\": {old}"), &format!("\"{key}\": 77"));
        }
        std::fs::write(&hook.file, new).unwrap();
        changed += 1;
    }
    changed
}

// UP-1
#[test]
fn an_upgrade_keeps_the_users_values() {
    for agent in ["claude-code", "codex", "copilot-cli"] {
        let world = World::new();
        set_up(&world, agent);
        assert!(set_timeouts(&world) > 0, "{agent}: no timeouts");
        let mut server = Mcp::start(&world, agent);
        let text = server.call("ctx_upgrade", json!({"mode": "upgrade"})).ok().text();
        assert!(text.contains("context-mode-rs"), "{text}");
        let hooks = scan(&world.home).hooks;
        assert!(
            !hooks.is_empty() && hooks.iter().all(|h| h.timeout == Some(77.0)),
            "{agent}: {hooks:?}"
        );
        server.call("ctx_stats", json!({})).ok();
    }
}

// UP-1
#[test]
fn an_upgrade_restores_our_entries_and_leaves_the_rest() {
    let world = World::new();
    world.home_file(
        ".claude/settings.json",
        "{\n  // mine\n  \"model\": \"opus\",\n  \"hooks\": {}\n}\n",
    );
    let installed = set_up(&world, AGENT);
    let before = snapshot(&world.home);
    let file = &installed.hooks[0].file;
    let text = std::fs::read_to_string(file).unwrap();
    let ours = tests_e2e::binary::path().to_str().unwrap();
    std::fs::write(file, text.replace(ours, "/opt/older/context-mode-rs")).unwrap();
    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_upgrade", json!({})).ok();
    assert_eq!(scan(&world.home).hooks.len(), installed.hooks.len());
    let after = std::fs::read_to_string(file).unwrap();
    assert!(
        after.contains("// mine") && after.contains("\"model\": \"opus\""),
        "{after}"
    );
    assert!(!after.contains("/opt/older"), "{after}");
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        snapshot(&world.home).keys().collect::<Vec<_>>()
    );
}

// UP-2, LC-5
#[test]
fn an_uninstall_answers_and_then_ends() {
    for delete in [false, true] {
        let world = World::new();
        world.home_file(".claude/settings.json", "{\"model\":\"opus\"}\n");
        set_up(&world, AGENT);
        let mut server = Mcp::start(&world, AGENT);
        server.index("keep", "the stored text");
        let mut args = json!({"mode": "uninstall"});
        if delete {
            args["confirmDelete"] = json!(true);
        }
        server.call("ctx_upgrade", args).ok();
        assert!(
            server.wire.wait_exit(Duration::from_secs(3)).is_some(),
            "the server stays"
        );
        assert!(scan(&world.home).hooks.is_empty() && scan(&world.home).servers.is_empty());
        let settings = std::fs::read_to_string(world.home.join(".claude/settings.json")).unwrap();
        assert!(settings.contains("opus"), "{settings}");
        let left = files_below(&world.data);
        assert!(
            !left.iter().any(|f| f.parent().unwrap().ends_with("owners")),
            "{left:?}"
        );
        assert_eq!(
            world.stores().is_empty(),
            delete,
            "stored data without the user's word: {left:?}"
        );
    }
}

// UP-2
#[test]
fn an_unknown_mode_is_refused() {
    let world = World::new();
    Mcp::start(&world, AGENT)
        .call("ctx_upgrade", json!({"mode": "downgrade"}))
        .error_code("INVALID_ARGS");
}

// PU-1
#[test]
fn a_source_can_be_purged() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("wanted", "the heather is purple");
    let handle = server.index("unwanted", "the heather is brown").handle();
    server
        .call("ctx_purge", json!({"source": "unwanted"}))
        .ok()
        .has("1");
    server.search("heather").has("purple").lacks("brown");
    server.search("bro").lacks("heather is brown");
    for name in ["unwanted", &handle] {
        server
            .call("ctx_search", json!({"queries": [""], "source": name}))
            .lacks("brown");
    }
    server
        .call("ctx_purge", json!({"source": "unwanted"}))
        .lacks("brown");
    // The same text can be stored again.
    server.index("unwanted", "the heather is brown");
    server.search("heather").has("brown");
    doctor::assert_intact(&world);
}

// PU-1
#[test]
fn a_session_can_be_purged() {
    let world = World::new();
    Session::new(&world, AGENT, "other").say("the other request about gorse");
    let mut session = Session::new(&world, AGENT, "gone");
    session.say("my request about gorse");
    session.after(Tool::shell("make"), format!("gorse output\n{}", text::log(9_000)));
    let selector = session.server().flag_or_text("ctx_purge", "session", "gone");
    let by_id = selector.is_string();
    session.call("ctx_purge", &json!({"session": selector})).ok();
    if by_id {
        session
            .call("ctx_search", &json!({"queries": ["gorse"], "scope": "project"}))
            .ok()
            .lacks("gorse output");
        assert!(!session.resume().contains("my request"));
    }
    let args = json!({"queries": ["gorse"], "source": "prompt", "scope": "project"});
    session
        .call("ctx_search", &args)
        .ok()
        .has("the other request about gorse");
}

// PU-1
#[test]
fn a_project_can_be_purged_alone() {
    let world = World::new();
    let other = world.outside("work/other");
    world.init_repo(&other);
    let mut neighbour = Mcp::start_in(&world, AGENT, &other);
    neighbour.index("theirs", "bracken in the other project");
    let mut session = Session::new(&world, AGENT, "s");
    session.say("a request about bracken");
    session.server().index("mine", "bracken in this project");
    session.call("ctx_purge", &json!({"project": true})).ok();
    for args in [
        json!({"queries": ["bracken"], "scope": "project"}),
        json!({"queries": ["bracken"], "scope": "project", "source": "prompt"}),
        json!({"queries": [], "scope": "project", "sort": "timeline"}),
    ] {
        session
            .call("ctx_search", &args)
            .lacks("in this project")
            .lacks("a request about");
    }
    neighbour.search("bracken").has("bracken in the other project");
    session.server().index("again", "fern");
    session.server().search("fern").has("fern");
}
