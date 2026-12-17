//! One whole session per agent, in its own format: start, work, a large result, search, compaction, recall.

use serde_json::json;
use tests_e2e::{Compaction, Event, Replace, Session, Source, Tool, World, text};

const REQUEST: &str = "make the invoice export use the new date format";

// HK-6, HK-10, CS-2, CS-7, CS-8, CS-9, RE-1, SE-10, AG-1
#[track_caller]
fn whole_session(agent: &str) {
    let world = World::new();
    let file = world.file("src/export.rs", "a");
    let mut session = Session::new(&world, agent, "life");

    session.fire(&Event::Start(Source::Startup));
    session
        .say("remember that customers in Norway get the pelican layout")
        .nothing();
    session.say(REQUEST).nothing();
    session.before(Tool::shell("ls src")).nothing();
    session.edited(&file);

    // A large result, and the way back to it.
    let log = text::log_with(40_000, "warning: export.rs uses the retired marigold formatter");
    let effect = session.after(Tool::shell("make test"), log.clone());
    if session.host.replace() == Replace::All {
        let shown = effect.replaced();
        assert!(shown.len() * 10 < log.len(), "{} B shown", shown.len());
        assert!(shown.contains(&session.host.tool_name("ctx_search")), "{shown}");
    }
    let hit = session.call("ctx_search", &json!({"queries": ["marigold"]})).ok();
    hit.has("retired marigold formatter");
    let source = hit.handle();
    let page = session
        .call("ctx_search", &json!({"queries": [""], "source": source}))
        .ok();
    assert!(
        log.starts_with(&page.blocks[1]) || page.blocks[1].contains("step 000000"),
        "{}",
        page.blocks[1]
    );

    session.failed("cargo test export", 101, "thread 'export' panicked: wrong month");

    // Compaction.
    let added = session.compact("where were we?");
    if session.host.compaction() == Compaction::Never {
        assert_eq!(added, "", "this agent gives no compaction signal");
        let state = session.resume();
        assert!(
            state.contains(REQUEST) && state.contains("src/export.rs"),
            "{state}"
        );
        return;
    }
    assert!(added.len() <= 2_048 + 1_024 + 64, "{} B", added.len());
    for part in [REQUEST, "cargo test export", "src/export.rs"] {
        assert!(
            added.contains(part),
            "{part:?} is missing after the compaction: {added}"
        );
    }

    // Recall: the earlier remark comes back once, in the block or with the matching prompt.
    let first = session.say("which layout do customers in Norway get?");
    assert!(first.injected().len() <= 1_024, "{} B", first.injected().len());
    let both = format!("{added}\n{}", first.injected());
    assert!(both.contains("pelican"), "the earlier remark is lost: {both}");
    let second = session.say("which layout do customers in Norway get?");
    assert!(
        !second.injected().contains("pelican layout\n"),
        "a row is shown once: {second:?}"
    );
    assert!(
        !second.injected().contains("cargo test export"),
        "the block came twice: {second:?}"
    );
}

macro_rules! lifecycles {
    ($($name:ident: $agent:literal),* $(,)?) => {$(
        // HK-6, HK-10, CS-2, CS-7, CS-8, CS-9, RE-1, SE-10, AG-1
        #[test]
        fn $name() {
            whole_session($agent);
        }
    )*};
}

lifecycles! {
    claude_code_session: "claude-code",
    codex_session: "codex",
    gemini_session: "gemini",
    qwen_session: "qwen",
    copilot_cli_session: "copilot-cli",
    vscode_session: "vscode",
    kiro_session: "kiro",
    zcode_session: "zcode",
    pi_session: "pi",
    omp_session: "omp",
    opencode_session: "opencode",
}
