//! GP10: the report of saved bytes.

use std::time::Duration;

use serde_json::json;
use tests_e2e::bridge::Bridge;
use tests_e2e::proc;
use tests_e2e::world::files_below;
use tests_e2e::{Event, Mcp, Session, Tool, World, agents, text};

const AGENT: &str = "claude-code";

#[track_caller]
fn stats(server: &mut Mcp) -> String {
    server.call("ctx_stats", json!({})).ok().text()
}

/// Lines that contain `word`, ignoring case.
fn lines(text: &str, word: &str) -> Vec<String> {
    let word = word.to_lowercase();
    text.lines()
        .filter(|l| l.to_lowercase().contains(&word))
        .map(str::to_owned)
        .collect()
}

fn has_count(line: &str) -> bool {
    line.split(|c: char| !c.is_ascii_digit())
        .any(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
}

// ST-3
#[test]
fn no_calls_give_an_empty_report() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let text = stats(&mut server);
    assert!(text.to_lowercase().contains("session"), "{text}");
    assert!(
        lines(&text, "ctx_execute").iter().all(|l| !has_count(l)),
        "{text}"
    );
}

// ST-1
#[test]
fn saved_bytes_are_shown_per_scope_tool_and_agent() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "s");
    let before = stats(session.server());
    let produced = text::log(60_000);
    let shown = session.after(Tool::shell("make"), produced.clone());
    assert!(shown.replaced().len() < 1_500);
    session.server().shell(&text::print_log(90_000)).ok();
    let after = stats(session.server());
    assert_ne!(before, after);
    for word in ["session", "project", "all", "ctx_execute", "claude-code"] {
        assert!(!lines(&after, word).is_empty(), "no line about {word}: {after}");
    }
    assert!(
        lines(&after, "ctx_execute").iter().any(|l| has_count(l)),
        "{after}"
    );
    let lower = after.to_lowercase();
    for claim in [
        "$", "€", "usd", "cost", "minute", "hour", "seconds", "faster", "money",
    ] {
        assert!(
            !lower.contains(claim),
            "{claim:?} is a claim that we cannot measure: {after}"
        );
    }
}

// ST-1: more work gives a larger number, and other agents have their own
#[test]
fn each_agent_is_counted() {
    let world = World::new();
    for host in agents::ALL {
        Session::of(&world, host, host.id())
            .call(
                "ctx_execute",
                &json!({"language": "shell", "code": text::print_log(40_000)}),
            )
            .ok();
    }
    let text = stats(&mut Mcp::start(&world, AGENT));
    for host in agents::ALL {
        assert!(
            lines(&text, host.id()).iter().any(|l| has_count(l)),
            "{}: {text}",
            host.id()
        );
    }
}

// ST-3
#[test]
fn a_repeated_report_counts_once() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "s");
    let event = Event::post(Tool::shell("make"), text::log(50_000));
    let native = session.native(&event).unwrap();
    session.fire_native(&event, &native);
    let once = stats(session.server());
    session.fire_native(&event, &native);
    session.fire_native(&event, &native);
    // The report itself is a call of `ctx_stats`, so only lines about the shell result are compared.
    let telling = |text: &str| {
        lines(text, "bash")
            .into_iter()
            .chain(lines(text, "shell"))
            .collect::<Vec<_>>()
    };
    let twice = stats(session.server());
    assert!(
        !telling(&once).is_empty(),
        "no line about the agent's shell: {once}"
    );
    assert_eq!(telling(&once), telling(&twice));
}

// ST-3
#[test]
fn a_call_counts_for_the_session_that_made_it() {
    let world = World::new();
    let (mut bridge, _) = Bridge::start(&world, "pi");
    let mut stats = |session: &str| {
        bridge
            .call("ctx_stats", &world.project, session, &json!({}))
            .ok()
            .text()
    };
    stats("quiet");
    let before = stats("quiet");
    drop(stats("busy"));
    let (mut other, _) = Bridge::start(&world, "pi");
    let run = json!({"language": "shell", "code": text::print_log(200_000)});
    other.call("ctx_execute", &world.project, "busy", &run).ok();
    let after = stats("quiet");
    let busy = stats("busy");
    let own = |text: &str| {
        let (_, rest) = text.split_once("This session").unwrap();
        rest.split("This project").next().unwrap().to_owned()
    };
    assert_ne!(before, after, "the project total does not change");
    assert_ne!(own(&after), own(&busy), "both sessions have the same numbers");
}

// ST-2
#[test]
fn stores_of_other_projects_are_not_touched() {
    // A running server has rows in the log that are not in the database file yet.
    for running in [false, true] {
        other_stores_are_only_read(running);
    }
}

#[track_caller]
fn other_stores_are_only_read(running: bool) {
    let world = World::new();
    let other = world.outside("work/other");
    world.init_repo(&other);
    let mut server = Mcp::start_in(&world, AGENT, &other);
    server.shell(&text::print_log(50_000)).ok();
    let mut other = Some(server);
    if !running {
        assert!(other.take().unwrap().finish().is_some());
    }
    let store = world.only_store();
    let state = || -> Vec<_> {
        files_below(&store)
            .into_iter()
            .map(|p| (p.clone(), std::fs::metadata(p).unwrap().modified().unwrap()))
            .collect()
    };
    // The running server still indexes its text for a moment.
    let mut before = state();
    let quiet = proc::until(Duration::from_secs(10), || {
        std::thread::sleep(Duration::from_millis(200));
        let last = std::mem::replace(&mut before, state());
        last == before
    });
    assert!(quiet);
    let mut server = Mcp::start(&world, AGENT);
    let text = stats(&mut server);
    assert!(
        lines(&text, "all").iter().any(|l| has_count(l)),
        "the other project is missing: {text}"
    );
    assert_eq!(before, state());
    drop(other);
}
