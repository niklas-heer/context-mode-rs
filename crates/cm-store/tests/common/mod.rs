//! Shared helpers. Every store lives in a temporary home.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used,
    dead_code
)]

use std::path::Path;
use std::sync::Arc;

use cm_core::config::PolicyConfig;
use cm_core::context::SessionId;
use cm_core::project::Project;
use cm_core::store::{
    EventKind, Filter, Format, NewEvent, NewSource, Origin, Scope, SearchPage, Store, StoredSource, Stores,
    Usage, WriteBatch,
};
use cm_core::{AgentId, RequestCtx};
use cm_store::SqliteStores;

pub struct Home {
    pub dir: tempfile::TempDir,
    pub stores: SqliteStores,
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self { stores: fresh(), dir }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn project(&self, name: &str) -> Project {
        project(&self.dir.path().join("home"), name)
    }

    pub fn ctx(&self, session: &str) -> RequestCtx {
        ctx(&self.project("one"), session, 1_000)
    }

    pub fn store(&self) -> Arc<dyn Store> {
        self.stores.open(&self.project("one")).unwrap()
    }

    /// The same files through a new connection, as another process would see them.
    pub fn reopened(&self) -> Arc<dyn Store> {
        fresh().open(&self.project("one")).unwrap()
    }
}

pub fn fresh() -> SqliteStores {
    SqliteStores::new(PolicyConfig::default())
}

pub fn project(home: &Path, name: &str) -> Project {
    Project {
        key: format!("key-{name}"),
        worktree: format!("/work/{name}").into(),
        git_common_dir: None,
        cwd: format!("/work/{name}").into(),
        home: home.to_owned(),
    }
}

pub fn ctx(project: &Project, session: &str, now_ms: i64) -> RequestCtx {
    RequestCtx::new(
        AgentId::ClaudeCode,
        project.clone(),
        SessionId::new(session),
        now_ms,
    )
}

pub fn at(ctx: &RequestCtx, now_ms: i64) -> RequestCtx {
    RequestCtx {
        now_ms,
        ..ctx.clone()
    }
}

/// The same request from another checkout of the project.
pub fn in_worktree(ctx: &RequestCtx, path: &str) -> RequestCtx {
    let mut ctx = ctx.clone();
    ctx.project.worktree = path.into();
    ctx
}

pub fn text(label: &str, text: &str) -> NewSource {
    NewSource {
        label: label.to_owned(),
        text: text.to_owned(),
        format: Format::Text,
        origin: Origin::Index,
        replace_label: true,
        index_now: false,
        key: None,
    }
}

pub fn markdown(label: &str, body: &str) -> NewSource {
    NewSource {
        format: Format::Markdown,
        ..text(label, body)
    }
}

pub fn event(kind: EventKind, key: &str, body: &str) -> NewEvent {
    NewEvent {
        kind,
        key: key.to_owned(),
        body: body.to_owned(),
        ok: true,
        exit_code: None,
        tool: None,
    }
}

pub fn usage(tool: &str, produced: u64, returned: u64) -> Usage {
    Usage {
        tool: tool.to_owned(),
        produced,
        returned,
    }
}

pub fn sources(list: Vec<NewSource>) -> WriteBatch {
    WriteBatch {
        sources: list,
        ..WriteBatch::default()
    }
}

pub fn events(list: Vec<NewEvent>) -> WriteBatch {
    WriteBatch {
        events: list,
        ..WriteBatch::default()
    }
}

pub fn put(store: &dyn Store, ctx: &RequestCtx, new: NewSource) -> StoredSource {
    store.commit(ctx, sources(vec![new])).unwrap().sources.remove(0)
}

pub fn scope(scope: Scope) -> Filter {
    Filter {
        scope,
        ..Filter::default()
    }
}

pub fn named(source: &str) -> Filter {
    Filter {
        source: Some(source.to_owned()),
        ..Filter::default()
    }
}

pub fn search(store: &dyn Store, ctx: &RequestCtx, query: &str) -> SearchPage {
    store.search(ctx, query, &Filter::default(), 0, 100).unwrap()
}

pub fn labels(page: &SearchPage) -> Vec<&str> {
    page.hits.iter().map(|h| h.label.as_str()).collect()
}

/// Small deterministic generator (SplitMix64).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }

    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.below(list.len())]
    }
}

/// Text with a natural spread: few frequent words, many rare ones, identifiers and paths.
pub struct Corpus {
    rng: Rng,
    pub words: Vec<String>,
}

impl Corpus {
    pub fn new(seed: u64, words: usize) -> Self {
        let mut rng = Rng(seed);
        let parts = [
            "ba", "con", "de", "fer", "gra", "ho", "in", "ju", "ka", "lo", "mi", "nor", "pa", "qui", "ro",
            "sta", "ter", "um", "vi", "wo", "xe", "yo", "za", "tion", "ing", "er",
        ];
        let words = (0..words)
            .map(|_| (0..=1 + rng.below(3)).map(|_| *rng.pick(&parts)).collect())
            .collect();
        Self { rng, words }
    }

    pub fn word(&mut self) -> String {
        // A product of two draws favours the front of the list.
        let i = self.rng.below(self.words.len()) * self.rng.below(1_000) / 1_000;
        let i = i * self.rng.below(1_000) / 1_000;
        self.words[i].clone()
    }

    pub fn text(&mut self, bytes: usize) -> String {
        let mut out = String::with_capacity(bytes + 64);
        while out.len() < bytes {
            match self.rng.below(40) {
                0 => {
                    let (a, b, n) = (self.word(), self.word(), self.rng.below(9_999));
                    out.extend(["src/", &a, "/", &b, ".rs:", &n.to_string(), " "]);
                }
                1 => {
                    let (a, b) = (self.word(), self.word());
                    out.extend([a.as_str(), "_", &b, "() "]);
                }
                2 | 3 => out.push('\n'),
                4 => out.push_str("\n\n"),
                _ => {
                    out.push_str(&self.word());
                    out.push(' ');
                }
            }
        }
        out
    }
}
