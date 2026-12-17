//! Measurements. Run them with
//! `cargo test --release -p cm-store --test speed -- --ignored --nocapture --test-threads 1`.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used
)]

mod common;

use std::time::{Duration, Instant};

use cm_core::consts::SEARCH_HITS;
use cm_core::store::{EventKind, Filter, Scope, Stores, WriteBatch};
use common::{Corpus, Home, at, event, events, fresh, put, scope, sources, text, usage};

fn percentiles(name: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let at = |p: usize| times[(times.len() - 1) * p / 100];
    println!(
        "{name}: p50 {:.2?}, p95 {:.2?}, max {:.2?}",
        at(50),
        at(95),
        at(100)
    );
    at(95)
}

fn measure(name: &str, runs: usize, mut run: impl FnMut(usize)) -> Duration {
    let times = (0..runs).map(|i| {
        let start = Instant::now();
        run(i);
        start.elapsed()
    });
    percentiles(name, times.collect())
}

/// What the store adds to a hook: open, one transaction, drop.
#[test]
#[ignore = "measurement"]
fn open_and_commit() {
    let home = Home::new();
    let ctx = home.ctx("s");
    drop(home.reopened());
    let small = |i: usize| WriteBatch {
        events: vec![event(
            EventKind::Command,
            &format!("cargo test {i}"),
            "cargo test -p cm-store: exit 0",
        )],
        usage: vec![usage("Bash", 900, 900)],
        ..WriteBatch::default()
    };
    let hook = |i: usize| {
        home.reopened()
            .commit(&at(&ctx, i64::try_from(i).unwrap()), small(i))
            .unwrap();
    };
    measure("open + commit small event, no server", 2_000, hook);
    let server = home.store();
    let _owner = cm_store::Owner::register(&ctx.project, ctx.agent).unwrap();
    measure("open + commit small event, server has it open", 2_000, hook);
    measure("open only", 500, |_| drop(home.reopened()));
    let mut corpus = Corpus::new(1, 5_000);
    for size in [4_096, 16_384, 65_536, 1_048_576] {
        let texts: Vec<String> = (0..30).map(|_| corpus.text(size)).collect();
        measure(&format!("open + commit {} KiB output", size / 1_024), 30, |i| {
            let body = texts[i].get(..size).unwrap();
            home.reopened()
                .commit(&ctx, sources(vec![text("out", body)]))
                .unwrap();
        });
        measure("  excerpt of 256 B", 30, |i| {
            let id = server.find_source(&ctx, &common::named("out")).unwrap().unwrap();
            server.excerpt(&[id], &corpus.words[i], 256).unwrap();
        });
        if size > 65_536 {
            let start = Instant::now();
            assert_eq!(server.index_pending(u64::MAX).unwrap(), 0);
            println!("  indexing 30 of them: {:.2?} each", start.elapsed() / 30);
        }
    }
}

/// SE-12: p95 at most 30 ms with 20,000 chunks.
#[test]
#[ignore = "measurement"]
fn se12_search_twenty_thousand_chunks() {
    let home = Home::new();
    let store = home.store();
    let mut corpus = Corpus::new(2, 20_000);
    let start = Instant::now();
    let mut chunks = 0;
    let mut n = 0;
    while chunks < 20_000 {
        let body = corpus.text(20_000);
        let ctx = at(&home.ctx(&format!("session {}", n % 40)), n);
        let batch = WriteBatch {
            sources: vec![text(&format!("output {n}"), &body)],
            events: vec![event(EventKind::Command, &format!("run {n}"), &body[..200])],
            ..WriteBatch::default()
        };
        chunks += store.commit(&ctx, batch).unwrap().sources[0].chunks;
        n += 1;
    }
    let health = store.health(false).unwrap();
    println!(
        "{chunks} chunks in {n} sources, {} MiB database, built in {:.2?}",
        health.bytes >> 20,
        start.elapsed()
    );
    let ctx = home.ctx("session 3");
    let common: Vec<String> = corpus.words[..40].to_vec();
    let rare: Vec<String> = corpus.words[8_000..8_400].to_vec();
    let mut worst = Duration::ZERO;
    for (name, scope) in [
        ("worktree", scope(Scope::Worktree)),
        ("session", scope(Scope::Session)),
    ] {
        let run = |kind: &str, make: &dyn Fn(usize) -> String| {
            measure(&format!("{name}: {kind}"), 200, |i| {
                store.search(&ctx, &make(i), &scope, 0, SEARCH_HITS).unwrap();
            })
        };
        worst = worst
            .max(run("one rare word", &|i| rare[i].clone()))
            .max(run("one frequent word", &|i| common[i % 40].clone()))
            .max(run("three mixed words", &|i| {
                format!("{} {} {}", rare[i], rare[i + 1], common[i % 40])
            }))
            .max(run("five frequent words", &|i| {
                common[i % 35..i % 35 + 5].join(" ")
            }))
            .max(run("identifier", &|i| {
                format!("{}_{}", common[i % 40], common[(i * 7) % 40])
            }))
            .max(run("path", &|i| format!("src/{}/{}.rs", common[i % 40], rare[i])))
            .max(run("part of a path", &|i| {
                format!("rc/{}/{}.r", common[i % 40], rare[i])
            }))
            .max(run("typo", &|i| format!("{}q", rare[i])))
            .max(run("unknown word", &|i| format!("qqqqwwww{i}")));
    }
    assert!(worst <= Duration::from_millis(30), "p95 is {worst:?}");
    measure("search_events", 200, |i| {
        store
            .search_events(&ctx, &corpus.words[i], Scope::Project, &[], 10)
            .unwrap();
    });
    measure("timeline page", 50, |_| {
        store.timeline(&ctx, &Filter::default(), None, 20).unwrap();
    });
    let start = Instant::now();
    let id = put(store.as_ref(), &ctx, text("x", "one more")).id;
    println!("small commit: {:.2?}", start.elapsed());
    let start = Instant::now();
    store.purge(&ctx, cm_core::store::Purge::Source(id)).unwrap();
    println!("purge of one source: {:.2?}", start.elapsed());
    let start = Instant::now();
    let purged = store.purge(&ctx, cm_core::store::Purge::Session).unwrap();
    println!(
        "purge of a session with {} sources: {:.2?}",
        purged.sources,
        start.elapsed()
    );
}

/// ST-1 with many projects.
#[test]
#[ignore = "measurement"]
fn usage_of_a_hundred_projects() {
    let home = Home::new();
    for i in 0..100 {
        let project = home.project(&format!("p{i}"));
        let ctx = common::ctx(&project, "s", 0);
        let batch = WriteBatch {
            usage: vec![usage("Bash", 10, 5)],
            ..events(vec![event(EventKind::Prompt, "", "hello")])
        };
        fresh().open(&project).unwrap().commit(&ctx, batch).unwrap();
    }
    let store = home.store();
    measure("usage", 20, |_| {
        assert_eq!(store.usage(&home.ctx("s")).unwrap().all_projects[0].calls, 100);
    });
}
