//! Random sequences of commit, search, read, label lookup, indexing, reopening and purge against a simple model.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cm_core::consts::SYNC_INDEX_MAX;
use cm_core::store::{EventKind, Filter, Format, NewSource, Purge, Scope, SourceId, Store, Stores as _};
use cm_core::{RequestCtx, SessionId};
use common::{Home, Rng, at, event, events, fresh, in_worktree, text};

const WORDS: [&str; 12] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliett", "kilo",
    "lima",
];

struct Row {
    label: String,
    text: String,
    session: String,
    worktree: String,
    active: bool,
}

#[derive(Default)]
struct Model {
    sources: BTreeMap<i64, Row>,
    /// `seq` to session, worktree and body.
    events: BTreeMap<i64, (String, String, String)>,
    last_source: i64,
    last_event: i64,
}

fn sees(ctx: &RequestCtx, scope: Scope, session: &str, worktree: &str) -> bool {
    match scope {
        Scope::Session => session == ctx.session.as_str(),
        Scope::Worktree => worktree == ctx.project.worktree.to_str().unwrap(),
        Scope::Project => true,
    }
}

impl Model {
    fn visible<'a>(&'a self, ctx: &'a RequestCtx, scope: Scope) -> impl Iterator<Item = (&'a i64, &'a Row)> {
        self.sources
            .iter()
            .filter(move |(_, r)| r.active && sees(ctx, scope, &r.session, &r.worktree))
    }
}

fn body(rng: &mut Rng, large: bool) -> String {
    let len = if large { SYNC_INDEX_MAX / 4 } else { rng.below(40) };
    let mut out = String::new();
    for i in 0..len {
        // Few words per text, so that searches tell texts apart.
        out.push_str(rng.pick(&WORDS[..=i % 4]));
        out.push_str(rng.pick(&[" ", "\n", "\n\n", " é用户 ", " # "]));
    }
    out.push_str(rng.pick(&WORDS));
    out
}

fn run(seed: u64, steps: usize) {
    let home = Home::new();
    let mut rng = Rng(seed);
    let mut model = Model::default();
    let mut store: Arc<dyn Store> = home.store();
    let scopes = [Scope::Session, Scope::Worktree, Scope::Project];
    for step in 0..steps {
        let session = format!("s{}", rng.below(3));
        let worktree = format!("/w/{}", rng.below(2));
        let ctx = at(&in_worktree(&home.ctx(&session), &worktree), step as i64);
        let scope = *rng.pick(&scopes);
        let note = format!("seed {seed} step {step}");
        match rng.below(20) {
            0..=6 => {
                let large = rng.below(8) == 0;
                let new = NewSource {
                    format: *rng.pick(&[Format::Text, Format::Markdown, Format::Json, Format::Code]),
                    replace_label: rng.below(4) > 0,
                    index_now: rng.below(3) == 0,
                    ..text(&format!("label {}", rng.below(6)), &body(&mut rng, large))
                };
                let known = model.sources.values().any(|r| r.text == new.text);
                let stored = common::put(store.as_ref(), &ctx, new.clone());
                assert!(stored.id.0 > model.last_source, "{note}");
                assert_eq!(stored.unchanged, known, "{note}");
                model.last_source = stored.id.0;
                if new.replace_label {
                    let old = model
                        .sources
                        .values_mut()
                        .filter(|r| r.label == new.label && r.worktree == worktree);
                    old.for_each(|r| r.active = false);
                }
                let row = Row {
                    label: new.label,
                    text: new.text,
                    session,
                    worktree,
                    active: true,
                };
                model.sources.insert(stored.id.0, row);
            }
            7..=8 => {
                let text = body(&mut rng, false);
                let batch = events(vec![event(EventKind::Prompt, "", &text)]);
                let seq = store.commit(&ctx, batch).unwrap().events[0];
                assert!(seq > model.last_event, "{note}");
                model.last_event = seq;
                model.events.insert(seq, (session, worktree, text));
            }
            9..=11 => {
                let word = *rng.pick(&WORDS);
                let filter = Filter {
                    scope,
                    ..Filter::default()
                };
                let page = store.search(&ctx, word, &filter, 0, 100_000).unwrap();
                assert!(!page.more);
                let want: BTreeSet<&str> = model
                    .visible(&ctx, scope)
                    .filter(|(_, r)| r.text.contains(word))
                    .map(|(_, r)| r.text.as_str())
                    .collect();
                let mut found = BTreeSet::new();
                for hit in &page.hits {
                    let row = &model.sources[&hit.source.unwrap().0];
                    assert!(
                        row.active && sees(&ctx, scope, &row.session, &row.worktree),
                        "{note}"
                    );
                    let chunk = &row.text.as_bytes()[usize::try_from(hit.offset).unwrap()..];
                    let chunk = std::str::from_utf8(chunk).unwrap();
                    assert!(chunk.contains(hit.snippet.trim_matches('\n')), "{note}");
                    assert_eq!((&row.label, &row.session), (&hit.label, &hit.session.0), "{note}");
                    found.insert(row.text.as_str());
                }
                if want.is_empty() {
                    let fixed = page.corrected.is_empty() == page.hits.is_empty();
                    assert!(fixed, "{note}: {word} {:?}", page.corrected);
                } else {
                    assert_eq!(found, want, "{note}");
                }
                assert_eq!(
                    page.searched as usize,
                    model.visible(&ctx, scope).count(),
                    "{note}"
                );
            }
            12 => {
                let word = *rng.pick(&WORDS);
                let found = store.search_events(&ctx, word, scope, &[], 10_000).unwrap();
                let found: BTreeSet<i64> = found.iter().map(|e| e.seq).collect();
                let want = model
                    .events
                    .iter()
                    .filter(|(_, (s, w, b))| sees(&ctx, scope, s, w) && b.contains(word));
                assert_eq!(found, want.map(|(seq, _)| *seq).collect(), "{note}");
            }
            13..=14 => {
                let id = 1 + rng.below(usize::try_from(model.last_source).unwrap() + 2) as i64;
                let max = 1 + rng.below(9_000);
                let mut joined = String::new();
                let mut offset = Some(0);
                while let Some(at) = offset {
                    match store.read(&ctx, SourceId(id), at, max) {
                        Ok(page) => {
                            joined.push_str(&page.text);
                            offset = page.next_offset();
                        }
                        Err(e) => {
                            assert_eq!(e.code.as_str(), "NOT_FOUND", "{note}");
                            assert!(!model.sources.contains_key(&id), "{note}");
                            break;
                        }
                    }
                    if max < 50 && joined.len() > 2_000 {
                        break;
                    }
                }
                if let Some(row) = model.sources.get(&id) {
                    assert!(
                        row.text.starts_with(&joined) && (offset.is_some() || joined == row.text),
                        "{note}"
                    );
                }
            }
            15 => {
                let label = format!("label {}", rng.below(6));
                let filter = Filter {
                    scope,
                    source: Some(label.clone()),
                    ..Filter::default()
                };
                let want = model
                    .visible(&ctx, scope)
                    .filter(|(_, r)| r.label == label)
                    .map(|(id, _)| *id)
                    .max();
                assert_eq!(
                    store.find_source(&ctx, &filter).unwrap(),
                    want.map(SourceId),
                    "{note}"
                );
                let rows = store
                    .timeline(
                        &ctx,
                        &Filter {
                            scope,
                            ..Filter::default()
                        },
                        None,
                        100_000,
                    )
                    .unwrap();
                let events = model
                    .events
                    .values()
                    .filter(|(s, w, _)| sees(&ctx, scope, s, w))
                    .count();
                assert_eq!(rows.len(), model.visible(&ctx, scope).count() + events, "{note}");
            }
            16 => drop(store.index_pending(rng.below(200_000) as u64).unwrap()),
            17 => {
                store.close();
                store = fresh().open(&home.project("one")).unwrap();
            }
            18 => {
                let id = 1 + rng.below(usize::try_from(model.last_source).unwrap() + 1) as i64;
                let done = store.purge(&ctx, Purge::Source(SourceId(id))).unwrap();
                assert_eq!(
                    done.sources,
                    u64::from(model.sources.remove(&id).is_some()),
                    "{note}"
                );
            }
            _ => {
                let all = rng.below(4) == 0;
                let done = store
                    .purge(&ctx, if all { Purge::Project } else { Purge::Session })
                    .unwrap();
                let before = (model.sources.len(), model.events.len());
                model.sources.retain(|_, r| !all && r.session != session);
                model.events.retain(|_, (s, _, _)| !all && *s != session);
                let gone = (before.0 - model.sources.len(), before.1 - model.events.len());
                assert_eq!((done.sources as usize, done.events as usize), gone, "{note}");
            }
        }
    }
    let health = store.health(true).unwrap();
    assert_eq!(health.integrity_problem, None, "seed {seed}");
    assert_eq!(health.sources as usize, model.sources.len());
    for s in 0..3 {
        let session = format!("s{s}");
        let rows = store.session_events(&SessionId::new(&session)).unwrap();
        let want = model
            .events
            .iter()
            .filter(|(_, e)| e.0 == session)
            .map(|(seq, _)| *seq);
        assert!(rows.iter().map(|e| e.seq).eq(want));
    }
}

#[test]
fn the_store_behaves_like_the_model() {
    std::thread::scope(|s| {
        for seed in 1..=8 {
            s.spawn(move || run(seed, 250));
        }
    });
}

#[test]
#[ignore = "longer run of the test above"]
fn the_store_behaves_like_the_model_for_many_seeds() {
    for seed in 100..400 {
        run(seed, 400);
    }
}
