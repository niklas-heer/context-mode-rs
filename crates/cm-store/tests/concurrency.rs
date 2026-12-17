//! SQ-4 and SQ-5 with many threads and processes on one store.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used
)]

mod common;

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use cm_core::consts::SYNC_INDEX_MAX;
use cm_core::project::Project;
use cm_core::store::{EventKind, Filter, Purge, SourceId, Stores, WriteBatch};
use common::{Corpus, Rng, event, fresh, project, put, scope, search, sources, text, usage};

const ROLE: &str = "CM_STORE_TEST_ROLE";

/// Run one of the `child_*` tests of this binary in a process of its own.
fn spawn(child: &str, home: &std::path::Path, n: usize) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            child,
            "--ignored",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env(ROLE, n.to_string())
        .env("CM_STORE_TEST_HOME", home)
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn role() -> Option<(PathBuf, usize)> {
    let n = std::env::var(ROLE).ok()?.parse().unwrap();
    Some((std::env::var_os("CM_STORE_TEST_HOME").unwrap().into(), n))
}

fn wait(children: Vec<Child>) {
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
}

/// Like a hook: a new connection for each event.
#[test]
#[ignore = "started by the tests below"]
fn child_hook() {
    let Some((home, n)) = role() else { return };
    let project = project(&home, "one");
    let mut corpus = Corpus::new(n as u64, 500);
    for i in 0..25 {
        let ctx = common::ctx(&project, &format!("session {}", n % 3), i);
        let size = if i % 8 == 7 { SYNC_INDEX_MAX * 4 } else { 3_000 };
        let batch = WriteBatch {
            sources: vec![text(
                &format!("hook {n} {i}"),
                &format!("{} marker{n}x{i}", corpus.text(size)),
            )],
            events: vec![event(EventKind::Prompt, "", "go")],
            usage: vec![usage("Bash", 10, 1)],
            ..WriteBatch::default()
        };
        fresh().open(&project).unwrap().commit(&ctx, batch).unwrap();
    }
}

/// Like a server: one connection, reading and indexing.
#[test]
#[ignore = "started by the tests below"]
fn child_server() {
    let Some((home, n)) = role() else { return };
    let project = project(&home, "one");
    let stores = fresh();
    let store = stores.open(&project).unwrap();
    let ctx = common::ctx(&project, &format!("session {n}"), 0);
    let mut corpus = Corpus::new(99, 500);
    for i in 0..40 {
        search(store.as_ref(), &ctx, &corpus.word());
        store.index_pending(1 << 20).unwrap();
        store.usage(&ctx).unwrap();
        store.timeline(&ctx, &Filter::default(), None, 20).unwrap();
        if i % 10 == 9 {
            let mine = put(store.as_ref(), &ctx, text("server", &corpus.text(5_000)));
            store.purge(&ctx, Purge::Source(mine.id)).unwrap();
        }
    }
    store.close();
}

#[test]
#[ignore = "started by the tests below"]
fn child_open() {
    let Some((home, _)) = role() else { return };
    let project = project(&home, "one");
    assert_eq!(fresh().open(&project).unwrap().health(false).unwrap().schema, 1);
}

#[test]
#[ignore = "started by the tests below"]
fn child_index() {
    let Some((home, _)) = role() else { return };
    let store = fresh().open(&project(&home, "one")).unwrap();
    while store.index_pending(200_000).unwrap() > 0 {}
}

#[test]
fn sq4_servers_and_hooks_share_one_store() {
    let home = tempfile::tempdir().unwrap();
    let mut children: Vec<Child> = (0..4).map(|n| spawn("child_server", home.path(), n)).collect();
    children.extend((0..6).map(|n| spawn("child_hook", home.path(), n)));
    wait(children);

    let project = project(home.path(), "one");
    let store = fresh().open(&project).unwrap();
    let ctx = common::ctx(&project, "session 0", 0);
    assert_eq!(store.index_pending(u64::MAX).unwrap(), 0);
    let health = store.health(true).unwrap();
    assert_eq!(health.integrity_problem, None);
    assert_eq!((health.sources, health.events, health.pending), (150, 150, 0));
    assert_eq!(store.usage(&ctx).unwrap().project[0].calls, 150);
    // Each text was indexed, and once: all chunks of a source are found by one search and cover it exactly.
    for n in 0..6 {
        for i in 0..25 {
            let hits = search(store.as_ref(), &ctx, &format!("marker{n}x{i}")).hits;
            assert_eq!(hits.len(), 1, "marker{n}x{i}");
        }
    }
    // Two hooks wrote to each session, and the turns have no gap.
    let events = store.session_events(&ctx.session).unwrap();
    assert!(events.iter().map(|e| e.turn).eq(1..=50));
}

#[test]
fn sq5_many_processes_create_the_store_at_once() {
    for _ in 0..5 {
        let home = tempfile::tempdir().unwrap();
        wait((0..12).map(|n| spawn("child_open", home.path(), n)).collect());
        let store = fresh().open(&project(home.path(), "one")).unwrap();
        assert_eq!(store.health(true).unwrap().integrity_problem, None);
    }
}

#[test]
fn two_readers_never_index_twice_and_a_purge_in_between_is_safe() {
    let home = tempfile::tempdir().unwrap();
    let project = project(home.path(), "one");
    let ctx = common::ctx(&project, "s", 0);
    let mut corpus = Corpus::new(5, 1_000);
    let writer = fresh().open(&project).unwrap();
    let texts: Vec<String> = (0..6).map(|_| corpus.text(1_500_000)).collect();
    let ids: Vec<SourceId> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| put(writer.as_ref(), &ctx, text(&format!("t{i}"), t)).id)
        .collect();
    std::thread::scope(|s| {
        for n in 0..4 {
            let (project, ctx) = (&project, &ctx);
            s.spawn(move || {
                let store = fresh().open(project).unwrap();
                if n % 2 == 0 {
                    search(store.as_ref(), ctx, "anything");
                } else {
                    while store.index_pending(300_000).unwrap() > 0 {}
                }
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        for id in &ids[3..] {
            writer.purge(&ctx, Purge::Source(*id)).unwrap();
        }
    });
    let health = writer.health(true).unwrap();
    assert_eq!(
        (health.sources, health.pending, health.integrity_problem),
        (3, 0, None)
    );
    assert_indexed_once(&project, &texts[..3], health.chunks);
}

/// The ranges of all chunks of a text meet without overlap, and each chunk is in both indexes.
fn assert_indexed_once(project: &Project, texts: &[String], chunks: u64) {
    let conn = rusqlite::Connection::open(project.db_path()).unwrap();
    let mut rows = conn
        .prepare("SELECT id & 4294967295, len, id >> 32 FROM chunks ORDER BY id")
        .unwrap();
    let rows = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
    let rows: Vec<(i64, i64, i64)> = rows.unwrap().map(Result::unwrap).collect();
    for (i, t) in texts.iter().enumerate() {
        let mut at = 0;
        for (start, len, _) in rows.iter().filter(|r| r.2 == i as i64 + 1) {
            assert_eq!(*start, at);
            at += len;
        }
        assert_eq!(at, t.len() as i64);
    }
    assert_eq!(rows.len() as u64, chunks);
    for index in ["words", "trigrams"] {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {index}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count as u64, chunks, "{index}");
    }
}

#[test]
fn indexing_goes_on_after_a_process_was_killed() {
    let home = tempfile::tempdir().unwrap();
    let project = project(home.path(), "one");
    let ctx = common::ctx(&project, "s", 0);
    let mut corpus = Corpus::new(6, 1_000);
    let texts: Vec<String> = (0..3).map(|_| corpus.text(1_500_000)).collect();
    let store = fresh().open(&project).unwrap();
    for (i, t) in texts.iter().enumerate() {
        put(store.as_ref(), &ctx, text(&format!("t{i}"), t));
    }
    let total = store.index_pending(0).unwrap();
    let mut kills = 0;
    for ms in (20..).step_by(15).take(12) {
        let mut child = spawn("child_index", home.path(), 0);
        std::thread::sleep(std::time::Duration::from_millis(ms));
        child.kill().unwrap();
        kills += u32::from(!child.wait().unwrap().success());
    }
    assert!(kills > 0, "every process was done before it was killed");
    assert!(store.index_pending(0).unwrap() <= total);
    assert_eq!(store.index_pending(u64::MAX).unwrap(), 0);
    let health = store.health(true).unwrap();
    assert_eq!((health.pending, health.integrity_problem), (0, None));
    assert_indexed_once(&project, &texts, health.chunks);
}

#[test]
fn threads_share_one_store_and_flags_are_taken_once() {
    let home = common::Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let taken: usize = std::thread::scope(|s| {
        let pending = WriteBatch {
            set_compaction_pending: true,
            ..WriteBatch::default()
        };
        store.commit(&ctx, pending).unwrap();
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let (store, home) = (&store, &home);
                s.spawn(move || {
                    let mine = if n % 2 == 0 {
                        std::sync::Arc::clone(store)
                    } else {
                        home.reopened()
                    };
                    let ctx = home.ctx("s");
                    let mut rng = Rng(n);
                    for i in 0..20 {
                        let body = format!("thread {n} text {i} {}", rng.next());
                        mine.commit(&ctx, sources(vec![text(&format!("{n}/{i}"), &body)]))
                            .unwrap();
                        search(mine.as_ref(), &ctx, "thread");
                    }
                    usize::from(mine.take_compaction_pending(&ctx.session).unwrap())
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    });
    assert_eq!(taken, 1);
    let page = store
        .search(&ctx, "thread", &scope(cm_core::store::Scope::Project), 0, 1_000)
        .unwrap();
    assert_eq!(page.hits.len(), 160);
    let handles: HashSet<_> = page.hits.iter().map(|h| h.source).collect();
    assert_eq!(handles.len(), 160);
}
