//! Policies that the user writes: PO-1 to PO-8.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice
)]

mod common;

use std::fs;
use std::path::PathBuf;

use cm_core::agent::ReplaceScope;
use cm_core::error::Code;
use cm_core::event::{Route, ToolKind};
use cm_core::exec::{ExecRequest, Language};
use cm_core::policy::{Decided, Gate as _, PolicyEngine as _, PostContext, PostDecision, PreDecision};
use cm_core::store::StoredRecording;
use cm_policy::{Engine, Library};
use common::{REPLACEABLE, World, agent, call, fetch, mode, outcome, read, rule_of, shell, stored, world};

const ALLOWED: &str = "        Call::Fetch(fetch) => web_fetch(f, fetch),\n";

/// The built-in policy with one change.
fn changed(from: &str, to: &str) -> String {
    let source = Library::default_source();
    assert!(source.contains(from), "the built-in policy has no `{from}`");
    source.replacen(from, to, 1)
}

/// The tests in the built-in policy hold only for its own decisions.
fn without_tests(source: &str) -> String {
    source.split("\ntest \"").next().unwrap().to_owned()
}

/// Every web fetch is allowed.
fn lenient() -> String {
    without_tests(&changed(
        ALLOWED,
        "        Call::Fetch(_) => PreDecision::Allow,\n",
    ))
}

/// A web fetch ends with a trap.
fn broken() -> String {
    let source = changed(ALLOWED, "        Call::Fetch(_) => fail(f),\n");
    without_tests(&source)
        + "\npure fn fail(f: PreFacts) -> PreDecision {\n    let letters = [\"a\"]\n    PreDecision::Deny(letters[7], f.tool)\n}\n"
}

fn library(world: &World) -> Library {
    Library::new(world.home.path())
}

fn activate(world: &World, source: &str) -> String {
    library(world)
        .activate(&world.policy("policy.mr", source))
        .unwrap()
}

fn decide(world: &World, engine: &Engine, kind: ToolKind) -> Decided<PreDecision> {
    engine.pre_tool(&world.ctx(), &agent(ReplaceScope::All), Route::Tools, &call(kind))
}

fn page() -> ToolKind {
    fetch("https://a.dev/x")
}

#[test]
fn po3_the_built_in_policy_passes_its_own_check() {
    let world = world();
    let file = world.policy("copy.mr", Library::default_source());
    let message = library(&world).check(&file).unwrap();
    assert!(message.contains("4 tests passed"), "{message}");
    assert!(!world.home.path().join("policy").exists(), "check stores nothing");
    assert_eq!(world.engine().status().active, "default");
}

#[test]
fn po3_activation_takes_effect_at_once_and_stores_private_files() {
    let world = world();
    let engine = world.engine();
    assert_eq!(rule_of(&decide(&world, &engine, page()).value), Some("web_fetch"));
    let id = activate(&world, &lenient());
    assert_eq!(id.len(), 64);
    // The same engine, as in a long-running server.
    assert_eq!(decide(&world, &engine, page()).value, PreDecision::Allow);
    assert_eq!(engine.status().active, id);

    let policy = world.home.path().join("policy");
    assert_eq!(fs::read_to_string(policy.join("active")).unwrap().trim(), id);
    assert_eq!(
        fs::read_to_string(policy.join(format!("versions/{id}.mr"))).unwrap(),
        lenient()
    );
    assert_eq!(mode(&policy), 0o700);
    let files = [policy.clone(), policy.join("versions")]
        .iter()
        .flat_map(|d| fs::read_dir(d).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect::<Vec<PathBuf>>();
    assert!(files.len() >= 4);
    for file in files {
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
}

#[test]
fn po3_editing_the_file_changes_nothing_until_the_next_activation() {
    let world = world();
    let id = activate(&world, &lenient());
    world.policy("policy.mr", &broken());
    assert_eq!(decide(&world, &world.engine(), page()).value, PreDecision::Allow);

    // A stored version that was edited no longer counts.
    let stored = world.home.path().join(format!("policy/versions/{id}.mr"));
    fs::write(&stored, format!("{}\n// edited\n", lenient())).unwrap();
    let engine = world.engine();
    assert_eq!(rule_of(&decide(&world, &engine, page()).value), Some("web_fetch"));
    let problem = engine.status().problem.unwrap();
    assert!(problem.contains("changed after its activation"), "{problem}");
}

#[test]
fn po3_a_repository_cannot_activate_a_policy() {
    let world = world();
    for dir in ["policy", ".context-mode-rs/policy"] {
        let dir = world.dir().join(dir);
        fs::create_dir_all(dir.join("versions")).unwrap();
        let id = cm_core::text::sha256_hex(lenient().as_bytes());
        fs::write(dir.join("active"), &id).unwrap();
        fs::write(dir.join(format!("versions/{id}.mr")), lenient()).unwrap();
    }
    let engine = world.engine();
    assert_eq!(engine.status().active, "default");
    assert!(rule_of(&decide(&world, &engine, page()).value).is_some());
}

#[test]
fn po3_check_refuses_what_cannot_work() {
    let world = world();
    let refuse = |source: &str| {
        let error = library(&world)
            .activate(&world.policy("bad.mr", source))
            .unwrap_err();
        assert_eq!(error.code, Code::InvalidArgs);
        assert!(error.message().contains("bad.mr:"), "{error}");
        error.message().to_owned()
    };
    let syntax = refuse("import host\n\npub fn pre_tool(");
    assert!(syntax.contains("bad.mr:3:"), "line and column: {syntax}");
    refuse("import host\n\npub fn helper() -> Int {\n    1\n}\n");
    let failing = format!(
        "{}\ntest \"mine\" {{\n    assert(false)\n}}\n",
        Library::default_source()
    );
    assert!(refuse(&failing).contains("test \"mine\" failed"));
    let extra = format!(
        "{}\nextern fn read_secret() -> String\n",
        Library::default_source()
    );
    refuse(&extra);
    // `post_tool` has no host calls in the contract.
    refuse(&changed(
        "pub pure fn post_tool(f: PostFacts) -> PostDecision {",
        "pub pure fn post_tool(f: Int) -> PostDecision {",
    ));
    let pattern = changed(
        "host.RedactionRule> {\n    []",
        "host.RedactionRule> {\n    [host.RedactionRule(name: \"x\", pattern: \"(\")]",
    );
    assert!(refuse(&pattern).contains("redaction pattern `x`"));
    let empty = pattern.replace("pattern: \"(\"", "pattern: \"a*\"");
    assert!(refuse(&empty).contains("matches an empty text"));
    assert!(library(&world).check(&world.dir().join("missing.mr")).is_err());
    assert_eq!(world.engine().status().active, "default");
}

#[test]
fn po4_the_built_in_policy_decides_after_a_trap() {
    let world = world();
    let id = activate(&world, &broken());
    let decided = decide(&world, &world.engine(), page());
    assert_eq!(rule_of(&decided.value), Some("web_fetch"));
    let recording = decided.recording.unwrap();
    assert_eq!(recording.program, id, "the recording shows the run that failed");
    assert!(recording.transcript.contains("out of bounds"));
    assert!(recording.effective.contains("web_fetch"));
    // Doctor is another process.
    let problem = world.engine().status().problem.unwrap();
    assert!(
        problem.contains("pre_tool") && problem.contains("out of bounds"),
        "{problem}"
    );
    // Other calls still use the active policy, and a new activation clears the problem.
    activate(&world, &lenient());
    assert_eq!(world.engine().status().problem, None);
}

#[test]
fn po4_a_run_without_end_stops_at_its_budget() {
    let world = world();
    let endless = broken().replace("=> fail(f)", "=> endless(0)")
        + "\npure fn endless(n: Int) -> PreDecision {\n    endless(n + 1)\n}\n";
    activate(&world, &endless);
    let start = std::time::Instant::now();
    let engine = world.engine();
    assert_eq!(rule_of(&decide(&world, &engine, page()).value), Some("web_fetch"));
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(engine.status().problem.is_some());
}

#[test]
fn po4_a_broken_pointer_falls_back_and_is_reported() {
    let world = world();
    activate(&world, &lenient());
    fs::write(world.home.path().join("policy/active"), "../../etc/passwd").unwrap();
    let engine = world.engine();
    assert!(rule_of(&decide(&world, &engine, page()).value).is_some());
    let problem = engine.status().problem.unwrap();
    assert!(problem.contains("context-mode-rs policy activate"), "{problem}");
}

#[test]
fn po2_a_policy_cannot_replace_what_the_floor_protects() {
    let world = world();
    let eager = changed(
        "    if f.may_replace && !asked_for {\n        PostDecision::Replace(\"large_result\", REPLACE_BUDGET)",
        "    if f.bytes > 0 {\n        PostDecision::Replace(\"always\", 999999)",
    );
    let eager = without_tests(&eager);
    activate(&world, &eager);
    let large = "x".repeat(20_000);
    let replaced = world.post(shell("ls"), &large, REPLACEABLE).value;
    assert!(
        matches!(replaced, PostDecision::Replace { budget: 16_384, .. }),
        "{replaced:?}"
    );
    for post in [
        PostContext {
            instruction_file: true,
            ..REPLACEABLE
        },
        PostContext {
            route: Route::None,
            ..REPLACEABLE
        },
        PostContext {
            lost_bet: true,
            ..REPLACEABLE
        },
    ] {
        assert_eq!(world.post(shell("ls"), &large, post).value, PostDecision::Store);
    }
    assert_eq!(
        world.post(read("/a", true), &large, REPLACEABLE).value,
        PostDecision::Store
    );
}

#[test]
fn po1_weights_come_from_the_policy() {
    let world = world();
    assert_eq!(world.engine().weights(), cm_core::policy::Weights::default());
    activate(&world, &changed("error: 900,", "error: 1,"));
    assert_eq!(world.engine().weights().error, 1);
}

#[test]
fn po5_recording_can_be_switched_off() {
    let mut world = world();
    let decided = decide(&world, &world.engine(), page());
    let recording = decided.recording.unwrap();
    assert_eq!(recording.entry, "pre_tool");
    assert_eq!(
        recording.program,
        cm_core::text::sha256_hex(Library::default_source().as_bytes())
    );
    assert_eq!(
        recording.effective,
        serde_json::to_string(&decided.value).unwrap()
    );
    world.config.policy.record = false;
    assert_eq!(decide(&world, &world.engine(), page()).recording, None);
}

/// A web fetch, a large read, a harmless command and a large result.
fn history(world: &World) -> Vec<StoredRecording> {
    let engine = world.engine();
    let large = world.file("big.log", 20_000);
    let post = engine.post_tool(
        &world.ctx(),
        &agent(ReplaceScope::All),
        &call(shell("ls -R")),
        &outcome(&"x".repeat(5_000)),
        REPLACEABLE,
    );
    vec![
        stored(1, decide(world, &engine, page())),
        stored(2, decide(world, &engine, read(&large, false))),
        stored(3, decide(world, &engine, shell("ls"))),
        stored(4, post),
    ]
}

#[test]
fn po6_replay_gives_the_same_decisions() {
    let world = world();
    let mut history = history(&world);
    // The file is gone and another policy is active, but the recording holds the answer.
    fs::remove_file(world.dir().join("big.log")).unwrap();
    activate(&world, &lenient());
    history.push(stored(5, decide(&world, &world.engine(), page())));
    let replayed = library(&world).replay(&history).unwrap();
    assert_eq!(
        (replayed.total, replayed.unchanged, replayed.exit_code()),
        (5, 5, 0),
        "{replayed:?}"
    );

    let text = &mut history[2].recording.transcript;
    *text = text.replace("Allow", "Forbid");
    history[1].recording.program = "0".repeat(64);
    let replayed = library(&world).replay(&history).unwrap();
    assert_eq!(replayed.changed.len(), 1);
    assert_eq!(replayed.changed[0].recording, 3);
    assert_eq!(replayed.inconclusive.len(), 1);
    assert!(
        replayed.inconclusive[0].1.contains("is not stored"),
        "{replayed:?}"
    );
}

#[test]
fn po6_impact_lists_each_changed_decision_with_its_cause() {
    let world = world();
    let history = history(&world);
    let file = world.policy("new.mr", &lenient());
    let same = world.policy("same.mr", Library::default_source());
    let library = library(&world);

    let impact = library.impact(&same, &history).unwrap();
    assert_eq!(
        (impact.total, impact.unchanged, impact.exit_code()),
        (4, 4, 0),
        "{impact:?}"
    );

    let impact = library.impact(&file, &history).unwrap();
    assert_eq!((impact.unchanged, impact.exit_code()), (3, 1), "{impact:?}");
    let [change] = impact.changed.as_slice() else {
        panic!("{impact:?}");
    };
    assert_eq!((change.recording, change.cause.as_str()), (1, "web_fetch"));
    assert_eq!(change.subject, "WebFetch `https://a.dev/x`");
    assert!(change.before.starts_with("deny (web_fetch)"), "{change:?}");
    assert_eq!(change.after, "allow");
    assert_eq!(
        world.engine().status().active,
        "default",
        "impact activates nothing"
    );

    let smaller = world.policy(
        "budget.mr",
        &changed(
            "const REPLACE_BUDGET: Int = 1024",
            "const REPLACE_BUDGET: Int = 128",
        ),
    );
    let impact = library.impact(&smaller, &history).unwrap();
    assert_eq!(impact.changed[0].cause, "large_result");
    assert_eq!(
        impact.changed[0].after,
        "replace (large_result): at most 128 bytes"
    );

    let trap = world.policy("trap.mr", &broken());
    let impact = library.impact(&trap, &history).unwrap();
    assert_eq!(impact.changed[0].cause, "trap");
    assert!(impact.changed[0].after.contains("out of bounds"), "{impact:?}");
}

#[test]
fn po6_impact_covers_runs_in_the_sandbox() {
    let world = world();
    let request = ExecRequest {
        language: Language::Shell,
        code: "make all".to_owned(),
        file: None,
        source: None,
        timeout: std::time::Duration::from_secs(1),
        network: false,
        write: false,
    };
    let decided = world.engine().approve_exec(&world.ctx(), request);
    assert!(decided.value.is_ok());
    let history = [stored(1, decided)];
    let strict = changed("SandboxGrant(run: true,", "SandboxGrant(run: false,");
    let impact = library(&world)
        .impact(&world.policy("strict.mr", &strict), &history)
        .unwrap();
    let [change] = impact.changed.as_slice() else {
        panic!("{impact:?}");
    };
    assert_eq!(
        (change.before.as_str(), change.entry.as_str()),
        ("run", "sandbox")
    );
    assert!(change.after.starts_with("refuse the run"), "{change:?}");
    assert!(change.subject.starts_with("shell `make"), "{change:?}");
}

#[test]
fn po6_impact_is_inconclusive_where_the_recording_has_no_answer() {
    let world = world();
    let mut history = history(&world);
    history.truncate(1);
    let curious = changed(
        ALLOWED,
        "        Call::Fetch(_) if host.file_size(\"/etc/hosts\") == None => PreDecision::Allow,\n        Call::Fetch(fetch) => web_fetch(f, fetch),\n",
    );
    let impact = library(&world)
        .impact(&world.policy("new.mr", &curious), &history)
        .unwrap();
    assert_eq!(impact.exit_code(), 2, "{impact:?}");
    assert!(
        impact.inconclusive[0]
            .1
            .contains("host.file_size(\"/etc/hosts\")"),
        "{impact:?}"
    );

    history[0].recording.extractor = 99;
    let same = world.policy("same.mr", Library::default_source());
    let impact = library(&world).impact(&same, &history).unwrap();
    assert!(impact.inconclusive[0].1.contains("extractor 99"), "{impact:?}");
    assert!(
        library(&world)
            .impact(&world.policy("bad.mr", "nonsense"), &history)
            .is_err()
    );
}

#[test]
fn po7_inspect_shows_the_whole_run() {
    let world = world();
    let shown = library(&world).inspect(&history(&world)[1]).unwrap();
    for part in [
        "pre_tool",
        "fuel ",
        "host.file_size(",
        "Some(20000)",
        "rule       large_read",
        "decision   deny",
        "bounded: false",
    ] {
        assert!(shown.contains(part), "no `{part}` in\n{shown}");
    }
}

#[test]
fn po8_rollback_goes_to_the_previous_version() {
    let world = world();
    let library = library(&world);
    assert_eq!(library.rollback().unwrap_err().code, Code::NotFound);
    let first = activate(&world, &lenient());
    let second = activate(&world, &broken());
    assert_ne!(first, second);
    assert_eq!(library.rollback().unwrap(), first);
    assert_eq!(world.engine().status().active, first);
    assert_eq!(library.rollback().unwrap(), second);
    library.rollback().unwrap();

    let fresh = common::world();
    activate(&fresh, &lenient());
    assert_eq!(self::library(&fresh).rollback().unwrap(), "default");
    assert_eq!(fresh.engine().status().active, "default");
}

#[test]
fn po5_prune_keeps_what_is_active_previous_or_recorded() {
    let world = world();
    let version = |n: u32| activate(&world, &changed("error: 900,", &format!("error: {n},")));
    let ids: Vec<String> = (1..=5).map(version).collect();
    assert_eq!(library(&world).prune(&ids[..1]).unwrap(), 2);
    let left = |id: &String| {
        world
            .home
            .path()
            .join(format!("policy/versions/{id}.mr"))
            .exists()
    };
    assert_eq!(
        ids.iter().map(left).collect::<Vec<_>>(),
        [true, false, false, true, true]
    );
    assert_eq!(library(&world).prune(&ids[..1]).unwrap(), 0);
}
