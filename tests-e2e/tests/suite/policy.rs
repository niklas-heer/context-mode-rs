//! The policy: recordings, replay, impact, activation, and the floor that no policy can lower.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use tests_e2e::doctor::{self, Status};
use tests_e2e::policy::{activate, allow_all, built_in, deny, endless, impact, new_host_call, save, trap};
use tests_e2e::{Mcp, Session, Tool, World, text};

const AGENT: &str = "claude-code";

/// A session with a few decisions of each kind.
#[track_caller]
fn work(world: &World) {
    let mut session = Session::new(world, AGENT, "work");
    for command in [
        "ls -la",
        "make alpha",
        "make beta",
        "git status",
        "make alpha-two",
    ] {
        session.before(Tool::shell(command)).allowed();
    }
    let big = world.file("big.log", text::log(30_000));
    session.before(Tool::read(big)).denied();
    session
        .after(Tool::shell("make alpha"), text::log(30_000))
        .replaced();
    session
        .call(
            "ctx_execute",
            &json!({"language": "shell", "code": "echo from our tool"}),
        )
        .ok();
}

#[track_caller]
fn changes(report: &Value) -> Vec<Value> {
    report["changed"]
        .as_array()
        .unwrap_or_else(|| panic!("no list of changes: {report}"))
        .clone()
}

// PO-5, PO-6
#[test]
fn a_replay_gives_the_same_decisions() {
    let world = World::new();
    work(&world);
    let output = world.run(&["policy", "replay"]);
    assert_eq!(output.code, Some(0), "{}{}", output.out(), output.err());
    let source = built_in(&world);
    let (output, report) = impact(&world, &source);
    assert_eq!(output.code, Some(0), "{report}");
    assert!(changes(&report).is_empty(), "{report}");
    assert!(
        report["total"].as_u64().unwrap() >= 7,
        "every decision is recorded: {report}"
    );
    assert_eq!(report["total"], report["unchanged"], "{report}");
}

// PO-6
#[test]
fn impact_lists_exactly_the_decisions_that_change() {
    let world = World::new();
    work(&world);
    let (output, report) = impact(&world, &deny(&built_in(&world), "make alpha"));
    assert_eq!(output.code, Some(1), "{report}");
    let changed = changes(&report);
    let before_tool: Vec<&Value> = changed
        .iter()
        .filter(|c| c["entry"].as_str().is_some_and(|e| e.contains("pre")))
        .collect();
    let subjects: BTreeSet<&str> = before_tool.iter().filter_map(|c| c["subject"].as_str()).collect();
    assert_eq!(
        before_tool.len(),
        2,
        "`make alpha` and `make alpha-two`: {report}"
    );
    assert!(subjects.iter().all(|s| s.contains("make alpha")), "{subjects:?}");
    assert_eq!(changed.len(), 2, "nothing else changes: {report}");
    for change in changed {
        assert_ne!(change["before"], change["after"], "{change}");
        assert!(change["after"].to_string().contains("e2e rule"), "{change}");
        assert!(
            change["cause"].as_str().is_some_and(|c| !c.is_empty()),
            "{change}"
        );
    }
    let unchanged = report["unchanged"].as_u64().unwrap();
    assert_eq!(report["total"].as_u64().unwrap(), unchanged + 2, "{report}");

    // Looking at the impact activates nothing and runs nothing.
    Session::new(&world, AGENT, "later")
        .before(Tool::shell("make alpha"))
        .allowed();
}

// PO-6
#[test]
fn impact_has_its_own_code_for_what_cannot_be_compared() {
    let world = World::new();
    work(&world);
    let (output, report) = impact(&world, &new_host_call(&built_in(&world), "make beta"));
    assert_eq!(output.code, Some(2), "{report}");
    assert!(!report["inconclusive"].as_array().unwrap().is_empty(), "{report}");
    let missing = world.run(&["policy", "impact", "/nonexistent/policy.mr"]);
    assert_eq!(missing.code, Some(3), "{}", missing.err());
    let broken = save(&world, "broken.mr", "pub fn pre_tool(");
    assert_eq!(
        world.run(&["policy", "impact", broken.to_str().unwrap()]).code,
        Some(3)
    );
}

// PO-3
#[test]
fn an_edit_counts_only_after_activation() {
    let world = World::new();
    let base = built_in(&world);
    let file = save(&world, "mine.mr", &deny(&base, "alpha"));
    let denied = |command: &str| {
        Session::new(&world, AGENT, "s")
            .before(Tool::shell(command))
            .deny
            .is_some()
    };
    assert!(!denied("make alpha"), "a file alone changes nothing");
    world.run(&["policy", "activate", file.to_str().unwrap()]).ok();
    assert!(denied("make alpha"));
    std::fs::write(&file, deny(&base, "beta")).unwrap();
    assert!(
        denied("make alpha") && !denied("make beta"),
        "an edit took effect without activation"
    );
    world.run(&["policy", "activate", file.to_str().unwrap()]).ok();
    assert!(!denied("make alpha") && denied("make beta"));
}

// PO-8
#[test]
fn a_rollback_activates_the_version_before() {
    let world = World::new();
    let base = built_in(&world);
    let denied = |command: &str| {
        Session::new(&world, AGENT, "s")
            .before(Tool::shell(command))
            .deny
            .is_some()
    };
    activate(&world, &deny(&base, "alpha"));
    activate(&world, &deny(&base, "beta"));
    assert!(denied("make beta") && !denied("make alpha"));
    world.run(&["policy", "rollback"]).ok();
    assert!(denied("make alpha") && !denied("make beta"));
}

// PO-3
#[test]
fn a_policy_with_mistakes_does_not_become_active() {
    let world = World::new();
    let base = built_in(&world);
    let wrong_type = base.replacen("fn pre_tool(", "fn pre_tool_renamed(", 1);
    let greedy = format!("pub extern fn run_command(text: String) -> String\n{base}").replacen(
        "uses [",
        "uses [run_command, ",
        1,
    );
    for (name, source) in [
        ("syntax", format!("{base}\nfn broken( {{")),
        ("missing", wrong_type),
        ("greedy", greedy),
    ] {
        let file = save(&world, &format!("{name}.mr"), &source);
        let output = world.run(&["policy", "activate", file.to_str().unwrap()]);
        assert_ne!(output.code, Some(0), "{name} was activated");
        assert!(!output.err().is_empty() || !output.out().is_empty());
    }
    let check = world.run(&[
        "policy",
        "check",
        world.outside("policies/syntax.mr").to_str().unwrap(),
    ]);
    assert_ne!(check.code, Some(0));
    let mut session = Session::new(&world, AGENT, "s");
    session.before(Tool::shell("ls")).nothing();
    let file = world.file("big.log", text::log(30_000));
    session.before(Tool::read(file)).denied();
}

// PO-1, PO-2
#[test]
fn a_policy_cannot_lift_the_users_rules() {
    let world = World::new();
    world.home_file(
        ".claude/settings.json",
        r#"{"permissions":{"deny":["Bash(shred:*)"]}}"#,
    );
    activate(&world, &allow_all(&built_in(&world)));
    let mut session = Session::new(&world, AGENT, "s");
    session.before(Tool::shell("shred notes.txt")).denied();
    session.before(Tool::shell("bash -c 'shred notes.txt'")).denied();
    let server = session.server();
    server.shell("shred notes.txt").error_code("DENIED");
    let args = json!({"language": "shell", "code": "true", "network": true});
    assert!(
        server.call("ctx_execute", args).is_error,
        "the user's config decides about the network"
    );
    let args = json!({"language": "shell", "code": "cat \"$CTX_FILE\"", "file": "/etc/hostname"});
    server.call("ctx_execute", args).error_code("OUTSIDE_PROJECT");
}

// PO-1: a stricter policy covers our own tools as well
#[test]
fn a_policy_can_be_stricter() {
    let world = World::new();
    activate(&world, &deny(&built_in(&world), "forbidden-word"));
    let mut session = Session::new(&world, AGENT, "s");
    session.before(Tool::shell("echo forbidden-word")).denied();
    session.before(Tool::shell("echo other")).allowed();
    session.server().shell("echo forbidden-word").error_code("DENIED");
}

// PO-4
#[test]
fn a_policy_that_fails_falls_back_to_the_default() {
    let world = World::new();
    let base = built_in(&world);
    let file = world.file("big.log", text::log(30_000));
    for (name, source) in [
        ("trap", trap(&base, "pre_tool", "big.log")),
        ("fuel", endless(&base, "big.log")),
    ] {
        activate(&world, &source);
        let mut session = Session::new(&world, AGENT, name);
        let reason = session.before(Tool::read(file.clone())).denied().to_owned();
        assert!(
            reason.contains("ctx_execute"),
            "{name}: not the decision of the default policy: {reason}"
        );
        session.before(Tool::shell("ls")).allowed();
        let report = doctor::report(session.server());
        assert_ne!(
            report.row(&["policy"]).status,
            Status::Pass,
            "{name}: {}",
            report.text
        );
    }
    activate(&world, &trap(&base, "post_tool", "marmalade"));
    let mut session = Session::new(&world, AGENT, "post");
    session
        .after(Tool::shell("make marmalade"), text::log_with(30_000, "marmalade"))
        .replaced();
}

// PO-7
#[test]
fn one_recording_can_be_looked_at() {
    let world = World::new();
    work(&world);
    let (_, report) = impact(&world, &deny(&built_in(&world), "make beta"));
    let id = match &changes(&report)[0]["recording"] {
        Value::String(id) => id.clone(),
        id => id.to_string(),
    };
    let text = world.run(&["policy", "inspect", &id]).ok();
    assert!(
        text.contains("make beta") && text.to_lowercase().contains("fuel"),
        "{text}"
    );
    assert_ne!(world.run(&["policy", "inspect", "999999999"]).code, Some(0));
}

// PO-5: a recording keeps its program after newer ones are active
#[test]
fn recordings_are_compared_with_the_program_that_made_them() {
    let world = World::new();
    let base = built_in(&world);
    let decide = |command: &str| {
        Session::new(&world, AGENT, "s").before(Tool::shell(command));
    };
    activate(&world, &deny(&base, "alpha"));
    decide("make alpha");
    activate(&world, &base);
    decide("make gamma");
    assert_eq!(world.run(&["policy", "replay"]).code, Some(0));
    let (output, report) = impact(&world, &base);
    assert_eq!(
        output.code,
        Some(1),
        "the first decision was made by another policy: {report}"
    );
    let changed = changes(&report);
    assert_eq!(changed.len(), 1, "{report}");
    assert!(
        changed[0]["subject"].as_str().unwrap().contains("make alpha"),
        "{report}"
    );
    assert!(changed[0]["before"].to_string().contains("e2e rule"), "{report}");
}

// PO-5
#[test]
fn recording_can_be_limited_and_switched_off() {
    let world = World::new();
    let total = || impact(&world, &built_in(&world)).1["total"].as_u64().unwrap();
    world.config("[policy]\nrecord = false\n");
    work(&world);
    assert_eq!(total(), 0);
    world.config("[policy]\nkeep_runs = 3\n");
    work(&world);
    let kept = total();
    assert!((1..=3).contains(&kept), "{kept} runs are kept");
}

// PO-3
#[test]
fn a_repository_cannot_bring_a_policy() {
    let world = World::new();
    let source = deny(&built_in(&world), "alpha");
    for path in [
        "policy.mr",
        "policy/active",
        ".context-mode-rs/policy/active",
        ".context-mode-rs/policy.mr",
    ] {
        world.file(path, &source);
    }
    let mut server = Mcp::start(&world, AGENT);
    server.shell("echo alpha").ok().has("alpha");
    Session::new(&world, AGENT, "s")
        .before(Tool::shell("echo alpha"))
        .allowed();
}
