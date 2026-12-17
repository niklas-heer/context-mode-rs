//! Keeps `docs/testing.md` true: every requirement has a row, and every named test exists.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::json;
use tests_e2e::{Event, Outcome, Tool, agent::Site, agents};

const SOURCES: [(&str, &str); 14] = [
    ("coverage", include_str!("coverage.rs")),
    ("gp01_install", include_str!("gp01_install.rs")),
    ("gp02_tools", include_str!("gp02_tools.rs")),
    ("gp03_routing", include_str!("gp03_routing.rs")),
    ("gp04_execution", include_str!("gp04_execution.rs")),
    ("gp05_search", include_str!("gp05_search.rs")),
    ("gp06_compaction", include_str!("gp06_compaction.rs")),
    ("gp07_identity", include_str!("gp07_identity.rs")),
    ("gp08_concurrency", include_str!("gp08_concurrency.rs")),
    ("gp09_sandbox", include_str!("gp09_sandbox.rs")),
    ("gp10_stats", include_str!("gp10_stats.rs")),
    ("gp11_care", include_str!("gp11_care.rs")),
    ("lifecycle", include_str!("lifecycle.rs")),
    ("policy", include_str!("policy.rs")),
];
const BEHAVIOR: &str = include_str!("../../../docs/behavior.md");
const TESTING: &str = include_str!("../../../docs/testing.md");

/// `module::test` for each plain test, and for each name that a macro of the module lists.
fn tests() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (module, source) in SOURCES {
        let lines: Vec<&str> = source.lines().map(str::trim).collect();
        for (i, line) in lines.iter().enumerate() {
            let name = if *line == "#[test]" {
                lines[i + 1..]
                    .iter()
                    .find_map(|l| l.strip_prefix("fn ")?.split_once('('))
                    .map(|(name, _)| name)
            } else {
                line.split_once(": \"")
                    .filter(|(_, rest)| rest.ends_with("\","))
                    .map(|(name, _)| name)
            };
            if let Some(name) = name.filter(|n| {
                n.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            }) {
                found.insert(format!("{module}::{name}"));
            }
        }
    }
    found
}

/// Ids such as `EX-2b` at the start of a requirement.
fn requirements() -> Vec<&'static str> {
    BEHAVIOR
        .lines()
        .filter_map(|l| l.strip_prefix("- **")?.split_once("**"))
        .map(|(id, _)| id)
        .filter(|id| id.as_bytes().get(2) == Some(&b'-'))
        .collect()
}

#[test]
fn every_requirement_has_a_row() {
    let ids = requirements();
    assert!(ids.len() > 90, "{}", ids.len());
    let missing: Vec<_> = ids
        .into_iter()
        .filter(|id| !TESTING.contains(&format!("\n| {id} |")))
        .collect();
    assert!(missing.is_empty(), "no row in docs/testing.md for {missing:?}");
}

#[test]
fn every_named_test_exists() {
    let tests = tests();
    let named: BTreeSet<String> = TESTING
        .split('`')
        .filter(|w| w.contains("::") && !w.contains(' '))
        .map(str::to_owned)
        .collect();
    assert!(named.len() > 100, "{}", named.len());
    let unknown: Vec<_> = named.iter().filter(|n| !tests.contains(*n)).collect();
    assert!(
        unknown.is_empty(),
        "docs/testing.md names tests that do not exist: {unknown:?}"
    );
}

#[test]
fn every_agent_can_write_the_events_that_the_suite_needs() {
    let site = Site {
        session: "s",
        cwd: Path::new("/work/app"),
        call: "t1",
        subagent: None,
    };
    for host in agents::ALL {
        for event in [
            Event::prompt("hello"),
            Event::Pre(Tool::shell("ls")),
            Event::post(Tool::shell("ls"), "a"),
            Event::failed(Tool::shell("ls"), 2, "no"),
            Event::Pre(Tool::Own("ctx_search".into(), json!({"queries": ["x"]}))),
            Event::Post(Tool::Edit("/work/app/a.rs".into()), Outcome::Text("done".into())),
        ] {
            let native = host
                .native(&site, &event)
                .unwrap_or_else(|| panic!("{}: {event:?}", host.id()));
            assert!(
                native.json.is_object() && !native.name.is_empty(),
                "{}: {native:?}",
                host.id()
            );
        }
    }
}
