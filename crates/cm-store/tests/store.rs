//! Writing, labels, journal, session state, usage and purge, through the `Store` trait.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used
)]

mod common;

use cm_core::config::PolicyConfig;
use cm_core::policy::Recording;
use cm_core::store::{
    Cursor, EventKind, Filter, NewSource, Origin, Purge, Purged, Scope, SourceId, Store, Stores, WriteBatch,
};
use cm_core::{AgentId, SessionId};
use cm_store::SqliteStores;
use common::{Home, at, event, events, in_worktree, labels, named, put, scope, search, sources, text, usage};

#[test]
fn ix6_a_label_finds_the_new_text_and_the_old_handle_the_old_one() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let old = put(store.as_ref(), &ctx, text("notes", "first version"));
    let other_tree = in_worktree(&ctx, "/work/two");
    let theirs = put(store.as_ref(), &other_tree, text("notes", "their version"));
    let new = put(store.as_ref(), &ctx, text("notes", "second version"));
    assert!(new.id > old.id);
    let find = |name: &str| store.find_source(&ctx, &named(name)).unwrap();
    assert_eq!(find("notes"), Some(new.id));
    assert_eq!(find(&old.id.to_string()), Some(old.id));
    assert_eq!(store.read(&ctx, old.id, 0, 100).unwrap().text, "first version");
    assert_eq!(
        store.find_source(&other_tree, &named("notes")).unwrap(),
        Some(theirs.id)
    );
    assert_eq!(find("nothing"), None);
    assert_eq!(find("s999"), None);

    // Search follows the label, and the handle still searches the old text.
    let page = search(store.as_ref(), &ctx, "version");
    assert_eq!(
        page.hits.iter().map(|h| h.source).collect::<Vec<_>>(),
        [Some(new.id)]
    );
    let page = store
        .search(&ctx, "version", &named(&old.id.to_string()), 0, 5)
        .unwrap();
    assert_eq!(page.hits[0].source, Some(old.id));
    let only = Filter {
        only: vec![old.id],
        ..Filter::default()
    };
    assert_eq!(
        store.search(&ctx, "version", &only, 0, 5).unwrap().hits[0].source,
        Some(old.id)
    );

    // Without replacing, both stay.
    let third = put(
        store.as_ref(),
        &ctx,
        NewSource {
            replace_label: false,
            ..text("notes", "third version")
        },
    );
    assert_eq!(find("notes"), Some(third.id));
    assert_eq!(search(store.as_ref(), &ctx, "version").hits.len(), 2);
}

#[test]
fn ix6_reserved_labels_and_labels_that_look_like_handles() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    assert_eq!(
        put(store.as_ref(), &ctx, text("decision", "x")).label,
        "decision (user)"
    );
    assert_eq!(
        put(store.as_ref(), &ctx, text("prompt", "y")).label,
        "prompt (user)"
    );
    let odd = put(store.as_ref(), &ctx, text("s77", "z"));
    assert_eq!(store.find_source(&ctx, &named("s77")).unwrap(), Some(odd.id));
}

#[test]
fn ix7_identical_content_is_stored_and_indexed_once() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let first = put(store.as_ref(), &ctx, text("a", "the same words"));
    let chunks = store.health(false).unwrap().chunks;
    let second = put(store.as_ref(), &ctx, text("b", "the same words"));
    assert!(!first.unchanged && second.unchanged);
    assert_ne!(first.id, second.id);
    assert_eq!(second.chunks, first.chunks);
    assert_eq!(store.health(false).unwrap().chunks, chunks);
    // The text stays as long as one source uses it.
    store.purge(&ctx, Purge::Source(first.id)).unwrap();
    assert_eq!(labels(&search(store.as_ref(), &ctx, "words")), ["b"]);
    let empty = put(store.as_ref(), &ctx, text("empty", ""));
    assert!(!empty.pending && empty.chunks == 0);
    assert_eq!(store.read(&ctx, empty.id, 0, 10).unwrap().text, "");
}

#[test]
fn turns_count_prompts_of_the_session() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let prompt = || event(EventKind::Prompt, "", "go");
    let edit = || event(EventKind::Edit, "a.rs", "");
    store
        .commit(&ctx, events(vec![edit(), prompt(), edit()]))
        .unwrap();
    store.commit(&home.ctx("other"), events(vec![prompt()])).unwrap();
    let seqs = store.commit(&ctx, events(vec![prompt(), edit()])).unwrap().events;
    let rows = store.session_events(&SessionId::new("s")).unwrap();
    assert_eq!(rows.iter().map(|e| e.turn).collect::<Vec<_>>(), [0, 1, 1, 2, 2]);
    assert!(rows.is_sorted_by_key(|e| e.seq));
    let last = store.event(seqs[1]).unwrap().unwrap();
    assert_eq!(&last, rows.last().unwrap());
    assert_eq!(
        (last.agent, last.worktree.as_str(), last.at_ms),
        (AgentId::ClaudeCode, "/work/one", 1_000)
    );
    assert_eq!(store.event(9_999).unwrap(), None);
}

#[test]
fn se7_the_timeline_pages_rows_with_equal_times_once() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    for ms in [30, 10, 20, 20, 20] {
        let batch = WriteBatch {
            sources: vec![text(&format!("at {ms}"), &format!("text\nmore {ms}"))],
            events: vec![
                event(EventKind::Command, "make", "make\nsecond line"),
                event(EventKind::Edit, "src/a.rs", ""),
                event(EventKind::Question, "q", "[]"),
            ],
            ..WriteBatch::default()
        };
        store.commit(&at(&ctx, ms), batch).unwrap();
    }
    let all = store.timeline(&ctx, &Filter::default(), None, 100).unwrap();
    // Two versions of `at 20` were replaced, and questions are never shown.
    assert_eq!(all.len(), 3 + 10);
    assert!(all.is_sorted_by_key(|r| r.cursor));
    for size in 1..5 {
        let mut paged = Vec::new();
        let mut after = None;
        loop {
            let page = store.timeline(&ctx, &Filter::default(), after, size).unwrap();
            let Some(last) = page.last() else { break };
            after = Some(last.cursor);
            paged.extend(page);
        }
        assert_eq!(paged, all, "page size {size}");
    }
    // A plain time includes the rows of that millisecond.
    let from = Cursor { at_ms: 20, rank: 0 };
    let later = store.timeline(&ctx, &Filter::default(), Some(from), 100).unwrap();
    assert_eq!(later.len(), all.iter().filter(|r| r.cursor.at_ms >= 20).count());
    assert_eq!(later[0].cursor.at_ms, 20);

    let edit = all.iter().find(|r| r.label == "edit").unwrap();
    assert_eq!(edit.first_line, "src/a.rs");
    let command = all.iter().find(|r| r.label == "command").unwrap();
    assert!(command.first_line == "make" && command.handle.starts_with('#'));
    let source = all.iter().find(|r| r.label == "at 30").unwrap();
    assert!(source.first_line == "text" && source.handle.starts_with('s'));

    let prompt = events(vec![event(EventKind::Prompt, "", "hello")]);
    store.commit(&ctx, prompt).unwrap();
    assert_eq!(store.timeline(&ctx, &named("prompt"), None, 9).unwrap().len(), 1);
    assert_eq!(store.timeline(&ctx, &named("at 30"), None, 9).unwrap().len(), 1);
    assert_eq!(
        store
            .timeline(&home.ctx("x"), &scope(Scope::Session), None, 9)
            .unwrap(),
        []
    );
}

#[test]
fn st1_st3_usage_counts_a_repeated_report_once() {
    let home = Home::new();
    let store = home.store();
    let mut ctx = home.ctx("s");
    assert_eq!(store.usage(&ctx).unwrap(), cm_core::store::UsageReport::default());
    let report = || WriteBatch {
        usage: vec![usage("Bash", 1_000, 100), usage("Read", 10, 10)],
        ..WriteBatch::default()
    };
    ctx.call_id = Some("call-1".into());
    store.commit(&ctx, report()).unwrap();
    home.reopened().commit(&ctx, report()).unwrap();
    let mut other = home.ctx("other");
    other.call_id = Some("call-1".into());
    other.agent = AgentId::Codex;
    store.commit(&other, report()).unwrap();

    let usage = store.usage(&ctx).unwrap();
    let rows = |list: &[cm_core::store::UsageRow]| -> Vec<_> {
        list.iter()
            .map(|r| (r.agent.clone(), r.tool.clone(), r.calls, r.produced, r.returned))
            .collect()
    };
    let row = |agent: &str, tool: &str, p, r| (agent.to_owned(), tool.to_owned(), 1, p, r);
    assert_eq!(
        rows(&usage.session),
        [
            row("claude-code", "Bash", 1_000, 100),
            row("claude-code", "Read", 10, 10)
        ]
    );
    assert_eq!(usage.project.len(), 4);
    assert_eq!(usage.project, usage.all_projects);

    // A host that numbers its calls again after a restart does so in a later turn.
    store
        .commit(&ctx, events(vec![event(EventKind::Prompt, "", "next")]))
        .unwrap();
    store.commit(&ctx, report()).unwrap();
    assert_eq!(store.usage(&ctx).unwrap().session[0].calls, 2);
    // Calls without an id are all counted.
    ctx.call_id = None;
    store.commit(&ctx, report()).unwrap();
    store.commit(&ctx, report()).unwrap();
    assert_eq!(store.usage(&ctx).unwrap().session[0].calls, 4);
}

#[test]
fn cs7_the_pending_flag_is_taken_once() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let take = |s: &dyn Store| s.take_compaction_pending(&ctx.session).unwrap();
    assert!(!take(store.as_ref()));
    let pending = || WriteBatch {
        set_compaction_pending: true,
        ..WriteBatch::default()
    };
    store.commit(&ctx, pending()).unwrap();
    assert!(!store.take_compaction_pending(&SessionId::new("other")).unwrap());
    assert!(take(home.reopened().as_ref()));
    assert!(!take(store.as_ref()));
    // A block that was delivered at session start is not due again at the next prompt.
    store.commit(&ctx, pending()).unwrap();
    store
        .commit(
            &ctx,
            WriteBatch {
                set_compacted: true,
                ..WriteBatch::default()
            },
        )
        .unwrap();
    assert!(!take(store.as_ref()));
    // An unknown session never has anything to deliver.
    let unknown = home.ctx("");
    store.commit(&unknown, pending()).unwrap();
    assert!(!store.take_compaction_pending(&unknown.session).unwrap());
}

#[test]
fn cs8_recalled_rows_are_remembered_until_the_next_compaction() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let state = || store.recall_state(&ctx.session).unwrap();
    assert_eq!(state(), (false, vec![]));
    let recalled = |rows: &[i64]| WriteBatch {
        recalled: rows.to_vec(),
        ..WriteBatch::default()
    };
    store
        .commit(
            &ctx,
            WriteBatch {
                set_compacted: true,
                ..recalled(&[4])
            },
        )
        .unwrap();
    store.commit(&ctx, recalled(&[9, 4])).unwrap();
    assert_eq!(state(), (true, vec![4, 9]));
    store
        .commit(
            &ctx,
            WriteBatch {
                set_compaction_pending: true,
                ..WriteBatch::default()
            },
        )
        .unwrap();
    assert_eq!(state(), (true, vec![]));
}

#[test]
fn hk7_reading_most_of_a_replaced_output_back_loses_the_bet() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let body = "0123456789".repeat(1_000);
    let replaced = NewSource {
        key: Some("cargo test".into()),
        origin: Origin::HostTool,
        ..text("out", &body)
    };
    let id = put(store.as_ref(), &ctx, replaced.clone()).id;
    let lost = || store.lost_bet(&ctx.session, "cargo test").unwrap();
    let read = |offset, max| drop(store.read(&ctx, id, offset, max).unwrap());
    assert!(!lost());
    read(0, 4_000);
    read(0, 4_000);
    read(2_000, 2_500);
    assert!(!lost(), "the same part twice counts once");
    store.read(&ctx, id, 0, usize::MAX).unwrap();
    assert!(!lost(), "a read for the program itself does not count");
    store.read(&home.ctx("other"), id, 0, 10_000).unwrap();
    assert!(!lost(), "another session does not count");
    read(9_000, 1_000);
    assert!(lost());
    assert!(!store.lost_bet(&ctx.session, "cargo build").unwrap());
    assert!(!store.lost_bet(&SessionId::new("other"), "cargo test").unwrap());
    // The answer stays when the command runs again.
    put(
        store.as_ref(),
        &ctx,
        NewSource {
            text: "new".into(),
            ..replaced
        },
    );
    assert!(lost());
}

fn recording(n: u32, size: usize) -> Recording {
    Recording {
        entry: "pre_tool".into(),
        program: "abc".into(),
        extractor: n,
        transcript: "t".repeat(size),
        effective: "{}".into(),
    }
}

#[test]
fn po5_recordings_are_limited_by_count_and_size() {
    let home = Home::new();
    let open = |record, keep_runs, keep_bytes| {
        let limits = PolicyConfig {
            record,
            keep_runs,
            keep_bytes,
        };
        SqliteStores::new(limits).open(&home.project("one")).unwrap()
    };
    let batch = |list: Vec<Recording>| WriteBatch {
        recordings: list,
        ..WriteBatch::default()
    };
    let ctx = home.ctx("s");
    let kept = |s: &dyn Store| -> Vec<u32> {
        s.recordings(100)
            .unwrap()
            .iter()
            .map(|r| r.recording.extractor)
            .collect()
    };
    let store = open(true, 5, 10_000);
    for n in 0..8 {
        store.commit(&ctx, batch(vec![recording(n, 10)])).unwrap();
    }
    assert_eq!(kept(store.as_ref()), [7, 6, 5, 4, 3]);
    let first = &store.recordings(1).unwrap()[0];
    assert_eq!(
        (first.recording.clone(), first.agent, first.at_ms),
        (recording(7, 10), AgentId::ClaudeCode, 1_000)
    );
    store
        .commit(&ctx, batch(vec![recording(8, 4_000), recording(9, 5_900)]))
        .unwrap();
    assert_eq!(kept(store.as_ref()), [9, 8, 7, 6, 5]);
    store.commit(&ctx, batch(vec![recording(10, 4_000)])).unwrap();
    assert_eq!(kept(store.as_ref()), [10, 9]);
    store.commit(&ctx, batch(vec![recording(11, 10_001)])).unwrap();
    assert_eq!(
        kept(store.as_ref()),
        [0_u32; 0],
        "one that is too large does not stay either"
    );
    open(false, 5, 10_000)
        .commit(&ctx, batch(vec![recording(12, 1)]))
        .unwrap();
    assert_eq!(kept(store.as_ref()), [0_u32; 0]);
}

#[test]
fn pu1_purge_removes_the_selection_everywhere_and_nothing_else() {
    let home = Home::new();
    let store = home.store();
    let fill = |session: &str, store: &dyn Store| {
        let mut ctx = home.ctx(session);
        ctx.call_id = Some("c".into());
        let batch = WriteBatch {
            sources: vec![
                text(
                    &format!("{session} own"),
                    &format!("treasure of {session} thesaurus{session}"),
                ),
                text(&format!("{session} shared"), "treasure for everybody"),
            ],
            events: vec![event(EventKind::Prompt, "", "find the treasure")],
            usage: vec![usage("Bash", 5, 1)],
            recordings: vec![recording(1, 5)],
            set_compaction_pending: true,
            recalled: vec![1],
            ..WriteBatch::default()
        };
        store.commit(&ctx, batch).unwrap()
    };
    let a = fill("aaaa", store.as_ref());
    let b = fill("bbbb", store.as_ref());
    let neighbour = home.project("two");
    let far = home.stores.open(&neighbour).unwrap();
    far.commit(
        &common::ctx(&neighbour, "aaaa", 0),
        sources(vec![text("x", "treasure")]),
    )
    .unwrap();

    let (ctx_a, ctx_b) = (home.ctx("aaaa"), home.ctx("bbbb"));
    let done = store.purge(&ctx_a, Purge::Session).unwrap();
    assert_eq!(
        done,
        Purged {
            sources: 2,
            events: 1,
            recordings: 1
        }
    );
    assert_eq!(labels(&search(store.as_ref(), &ctx_b, "treasure")).len(), 2);
    assert!(
        search(store.as_ref(), &ctx_b, "thesaurusaaaa")
            .corrected
            .iter()
            .all(|c| c.1 != "thesaurusaaaa")
    );
    assert_eq!(store.session_events(&ctx_a.session).unwrap(), []);
    assert_eq!(
        store
            .search_events(&ctx_a, "treasure", Scope::Project, &[], 9)
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .read(&ctx_a, a.sources[0].id, 0, 9)
            .unwrap_err()
            .to_string()
            .starts_with("NOT_FOUND")
    );
    assert_eq!(store.usage(&ctx_a).unwrap().session, []);
    assert_eq!(store.recall_state(&ctx_a.session).unwrap(), (false, vec![]));
    assert!(!store.take_compaction_pending(&ctx_a.session).unwrap());

    let done = store.purge(&ctx_b, Purge::Source(b.sources[0].id)).unwrap();
    assert_eq!(
        done,
        Purged {
            sources: 1,
            ..Purged::default()
        }
    );
    assert_eq!(
        store.purge(&ctx_b, Purge::Source(b.sources[0].id)).unwrap(),
        Purged::default()
    );
    assert_eq!(
        labels(&search(store.as_ref(), &ctx_b, "treasure")),
        ["bbbb shared"]
    );

    let done = store.purge(&ctx_a, Purge::Project).unwrap();
    assert_eq!(
        done,
        Purged {
            sources: 1,
            events: 1,
            recordings: 1
        }
    );
    let health = store.health(true).unwrap();
    assert_eq!(
        (health.sources, health.chunks, health.events, health.pending),
        (0, 0, 0, 0)
    );
    assert_eq!(health.integrity_problem, None);
    assert_eq!(store.usage(&ctx_b).unwrap().project, []);

    // Numbers are never used again, and the store still works.
    let again = fill("aaaa", store.as_ref());
    assert!(again.sources[0].id > b.sources[1].id && again.events[0] > b.events[0]);
    assert_eq!(search(store.as_ref(), &ctx_a, "treasure").hits.len(), 2);
    assert_eq!(
        labels(&search(
            far.as_ref(),
            &common::ctx(&neighbour, "q", 0),
            "treasure"
        )),
        ["x"]
    );
}

#[test]
fn pu1_purged_text_is_not_left_in_the_file() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let secret = "The launch code is PELICAN-7431-OMEGA, do not share it. ".repeat(300);
    let id = put(store.as_ref(), &ctx, text("secret", &secret)).id;
    put(store.as_ref(), &ctx, text("other", "harmless"));
    store.purge(&ctx, Purge::Source(id)).unwrap();
    let dir = home.project("one").store_dir();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let bytes = std::fs::read(entry.path()).unwrap_or_default();
        let found = bytes.windows(17).any(|w| w == b"PELICAN-7431-OMEG");
        assert!(!found, "{}", entry.path().display());
    }
}

#[test]
fn health_reports_counts_and_the_last_hook() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(store.as_ref(), &at(&ctx, 50), text("a", "b"));
    store
        .commit(&at(&ctx, 60), events(vec![event(EventKind::Index, "", "")]))
        .unwrap();
    assert_eq!(store.health(true).unwrap().last_hook, []);
    store
        .commit(&at(&ctx, 70), events(vec![event(EventKind::Command, "", "")]))
        .unwrap();
    let health = store.health(true).unwrap();
    assert_eq!(health.last_hook, [("claude-code".to_owned(), 70)]);
    assert_eq!((health.sources, health.chunks, health.events), (1, 1, 2));
    assert_eq!(
        (health.schema, health.integrity_problem),
        (health.expected_schema, None)
    );
    assert!(health.bytes > 0 && health.sqlite_version.starts_with("3."));
}

#[test]
fn missing_sources_are_named() {
    let home = Home::new();
    let store = home.store();
    let e = store.read(&home.ctx("s"), SourceId(12), 0, 5).unwrap_err();
    assert!(
        e.to_string().starts_with("NOT_FOUND: there is no source s12"),
        "{e}"
    );
}

/// A deleted row leaves its words in the parts of an index, and its text in free pages and in the log.
#[test]
fn pu1_purged_words_are_gone_from_the_files() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let mut ids = Vec::new();
    for i in 0..30 {
        let body = format!("part {i} says zyxwvutsrq{i} and lemonade");
        ids.push(put(store.as_ref(), &ctx, text(&format!("t{i}"), &body)).id);
    }
    let dir = ctx.project.db_path();
    let dir = dir.parent().unwrap();
    let found = || {
        let files = std::fs::read_dir(dir).unwrap().flatten();
        files.filter_map(|f| std::fs::read(f.path()).ok()).any(|bytes| {
            bytes
                .windows(8)
                .any(|w| w.eq_ignore_ascii_case(b"xwvutsrq") || w == b"wvutsrq1")
        })
    };
    assert!(found());
    for id in &ids {
        store.purge(&ctx, Purge::Source(*id)).unwrap();
    }
    assert!(!found());
}
