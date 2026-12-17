//! Tables and migrations.
//!
//! A chunk id is `blob << 32 | start`: the blob and the byte offset follow from the id, the chunks of a blob are one
//! range, and an id is never reused because blob ids are not. Text lives apart from the blob's counters, so that an
//! update of the indexing progress does not rewrite megabytes.
//!
//! `vocabulary` has each whole word once, for typo correction. `lexicon` has the words of each text, so that a purge
//! can tell which words no other text has.
//!
//! Writing the trigram index costs most of the time of a commit. With `automerge` 8 instead of 4, the slowest commits
//! of 64 KiB take a fifth less, and a search takes a fraction of a millisecond more.

use rusqlite::{Connection, TransactionBehavior};

use cm_core::error::{Code, Error};

use crate::db::Sql;

/// One script per schema version. Entry `n` brings version `n` to `n + 1`. Released entries never change.
const MIGRATIONS: [&str; 1] = ["
CREATE TABLE blobs(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  hash TEXT NOT NULL UNIQUE,
  format TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  indexed INTEGER NOT NULL DEFAULT 0,
  chunks INTEGER NOT NULL DEFAULT 0,
  ready INTEGER NOT NULL DEFAULT 0,
  head TEXT NOT NULL
);
CREATE INDEX blobs_pending ON blobs(id) WHERE ready = 0;
CREATE TABLE blob_text(id INTEGER PRIMARY KEY, body BLOB NOT NULL);
CREATE TABLE chunks(id INTEGER PRIMARY KEY, len INTEGER NOT NULL, title TEXT);
CREATE TABLE lexicon(id INTEGER PRIMARY KEY, words TEXT NOT NULL);
CREATE TABLE vocabulary(chars INTEGER NOT NULL, word TEXT NOT NULL, PRIMARY KEY(chars, word)) WITHOUT ROWID;
CREATE VIRTUAL TABLE words USING fts5(title, body, content='', contentless_delete=1,
  tokenize='porter unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE trigrams USING fts5(body, content='', contentless_delete=1, tokenize='trigram');
INSERT INTO trigrams(trigrams, rank) VALUES('automerge', 8);

CREATE TABLE sources(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  blob INTEGER NOT NULL,
  label TEXT NOT NULL,
  active INTEGER NOT NULL DEFAULT 1,
  session TEXT NOT NULL,
  worktree TEXT NOT NULL,
  agent TEXT NOT NULL,
  origin TEXT NOT NULL,
  key TEXT,
  at_ms INTEGER NOT NULL
);
CREATE INDEX sources_blob ON sources(blob);
CREATE INDEX sources_label ON sources(label);
CREATE INDEX sources_session ON sources(session, key);

CREATE TABLE events(
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  session TEXT NOT NULL,
  worktree TEXT NOT NULL,
  agent TEXT NOT NULL,
  turn INTEGER NOT NULL,
  at_ms INTEGER NOT NULL,
  kind TEXT NOT NULL,
  ok INTEGER NOT NULL,
  exit_code INTEGER,
  tool TEXT,
  key TEXT NOT NULL,
  body TEXT NOT NULL
);
CREATE INDEX events_session ON events(session);
CREATE VIRTUAL TABLE event_words USING fts5(key, body, content='', contentless_delete=1,
  tokenize='porter unicode61 remove_diacritics 2');

CREATE TABLE sessions(
  session TEXT PRIMARY KEY,
  turn INTEGER NOT NULL DEFAULT 0,
  compaction_pending INTEGER NOT NULL DEFAULT 0,
  compacted INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE recalled(session TEXT NOT NULL, seq INTEGER NOT NULL, PRIMARY KEY(session, seq)) WITHOUT ROWID;
CREATE TABLE page_ins(
  session TEXT NOT NULL,
  source INTEGER NOT NULL,
  first INTEGER NOT NULL,
  past INTEGER NOT NULL,
  PRIMARY KEY(session, source, first)
) WITHOUT ROWID;

CREATE TABLE usage(
  id INTEGER PRIMARY KEY,
  session TEXT NOT NULL,
  turn INTEGER NOT NULL,
  call_id TEXT,
  agent TEXT NOT NULL,
  tool TEXT NOT NULL,
  produced INTEGER NOT NULL,
  returned INTEGER NOT NULL,
  at_ms INTEGER NOT NULL
);
CREATE INDEX usage_call ON usage(session, call_id, turn) WHERE call_id IS NOT NULL;

CREATE TABLE recordings(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  at_ms INTEGER NOT NULL,
  session TEXT NOT NULL,
  agent TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  entry TEXT NOT NULL,
  program TEXT NOT NULL,
  extractor INTEGER NOT NULL,
  transcript TEXT NOT NULL,
  effective TEXT NOT NULL
);
CREATE TABLE recording_totals(runs INTEGER NOT NULL, bytes INTEGER NOT NULL);
INSERT INTO recording_totals VALUES(0, 0);
"];

/// The version this binary reads and writes: the number of migrations.
pub const SCHEMA: i64 = 1;

const CHUNK_SHIFT: u32 = 32;

/// Largest text in bytes. Offsets have 32 bits, and SQLite stores at most 10^9 bytes in one value.
pub const TEXT_MAX: usize = 1_000_000_000 - 4_096;

pub fn chunk_id(blob: i64, start: usize) -> i64 {
    blob << CHUNK_SHIFT | i64::try_from(start).unwrap_or(i64::from(u32::MAX))
}

pub fn blob_of(chunk: i64) -> i64 {
    chunk >> CHUNK_SHIFT
}

pub fn start_of(chunk: i64) -> u64 {
    u64::from(u32::try_from(chunk & i64::from(u32::MAX)).unwrap_or(0))
}

pub fn version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

/// Bring the schema to [`SCHEMA`]. Only the version is read when nothing is to do (SQ-5).
pub fn migrate(conn: &mut Connection) -> Sql<()> {
    if check(version(conn)?)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Another process may have migrated while this one waited for the lock.
    let found = version(&tx)?;
    if !check(found)? {
        let done = usize::try_from(found).unwrap_or(0);
        for script in MIGRATIONS.iter().skip(done) {
            tx.execute_batch(script)?;
        }
        tx.pragma_update(None, "user_version", SCHEMA)?;
    }
    Ok(tx.commit()?)
}

fn check(found: i64) -> Result<bool, Error> {
    if found > SCHEMA {
        return Err(Error::new(
            Code::DbNewer,
            format!(
                "the store has schema {found} and this binary knows {SCHEMA}. Update context-mode-rs to the newer \
                 version that wrote it"
            ),
        ));
    }
    Ok(found == SCHEMA)
}
