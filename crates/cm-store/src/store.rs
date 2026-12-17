//! [`Store`] on one SQLite connection.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use cm_core::config::PolicyConfig;
use cm_core::consts::{INDEX_BATCH, OUTPUT_CAP};
use cm_core::context::SessionId;
use cm_core::error::{Code, Error};
use cm_core::policy::Recording;
use cm_core::project::Project;
use cm_core::store::{
    Committed, Cursor, Event, EventKind, Filter, Health, Purge, Purged, Scope, SearchPage, SourceId, Store,
    StoredRecording, Stores, TextPage, TimelineRow, UsageReport, WriteBatch,
};
use cm_core::text::prefix;
use cm_core::{AgentId, RequestCtx, Result};

use crate::blob::{self, Plan, to_i64, to_u64, to_usize};
use crate::db::{self, Identity, Sql, Trim, sibling};
use crate::scope::{Rows, View};
use crate::{commit, journal, purge, query, schema, search, snippet, usage};

/// Opens `<home>/projects/<key>/context.db` and keeps it open.
pub struct SqliteStores {
    limits: PolicyConfig,
    open: Mutex<HashMap<PathBuf, Arc<SqliteStore>>>,
}

impl SqliteStores {
    /// `limits` bounds the recordings that are kept.
    pub fn new(limits: PolicyConfig) -> Self {
        Self {
            limits,
            open: Mutex::default(),
        }
    }
}

impl Stores for SqliteStores {
    fn open(&self, project: &Project) -> Result<Arc<dyn Store>> {
        let path = project.db_path();
        let mut open = lock(&self.open);
        if let Some(store) = open.get(&path).filter(|s| !s.is_closed()) {
            store.check_file()?;
            return Ok(Arc::clone(store) as Arc<dyn Store>);
        }
        let store = Arc::new(SqliteStore::open(project, self.limits.clone())?);
        open.insert(path, Arc::clone(&store));
        Ok(store)
    }
}

struct SqliteStore {
    path: PathBuf,
    identity: Identity,
    limits: PolicyConfig,
    /// `None` after `close`.
    open: Mutex<Option<Open>>,
}

struct Open {
    conn: Connection,
    /// Keeps cleanup away (SQ-7).
    _lock: File,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic rolls its transaction back, so the connection is still good.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SqliteStore {
    fn open(project: &Project, limits: PolicyConfig) -> Result<Self> {
        let path = project.db_path();
        let lock = db::lock_shared(project)?;
        let conn = db::open(&path).map_err(|e| e.into_error(&path))?;
        let identity = db::identity(&path).map_err(|_| db::gone(&path))?;
        Ok(Self {
            path,
            identity,
            limits,
            open: Mutex::new(Some(Open { conn, _lock: lock })),
        })
    }

    fn is_closed(&self) -> bool {
        lock(&self.open).is_none()
    }

    /// An open file can be deleted or replaced. Writes to it would be lost without an error (SQ-5).
    fn check_file(&self) -> Result<()> {
        match db::identity(&self.path) {
            Ok(found) if found == self.identity => Ok(()),
            _ => Err(db::gone(&self.path)),
        }
    }

    fn with<T>(&self, run: impl FnOnce(&mut Connection) -> Sql<T>) -> Result<T> {
        let mut open = lock(&self.open);
        let Some(open) = open.as_mut() else {
            return Err(Error::internal("the store is closed"));
        };
        self.check_file()?;
        run(&mut open.conn).map_err(|e| {
            self.check_file()
                .err()
                .unwrap_or_else(|| e.into_error(&self.path))
        })
    }

    /// One write transaction.
    fn write<T>(&self, run: impl FnOnce(&Transaction<'_>) -> Sql<T>) -> Result<T> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let out = run(&tx)?;
            tx.commit()?;
            db::trim_log(conn, &self.path, Trim::AfterWrite);
            Ok(out)
        })
    }

    /// Several reads that see the same state.
    fn read_with<T>(&self, run: impl FnOnce(&Connection) -> Sql<T>) -> Result<T> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
            run(&tx)
        })
    }

    /// Index a waiting blob until it is ready or `max` bytes are done. Other threads and processes get their turn
    /// after each transaction. Returns the bytes done here.
    fn index(&self, blob: i64, max: usize, check: impl Fn() -> Result<()>) -> Result<usize> {
        let Some((text, format)) = self.with(|conn| blob::waiting(conn, blob))? else {
            return Ok(0);
        };
        let plan = Plan::new(blob, &text, format);
        let mut done = 0;
        while done < max {
            check()?;
            match self.write(|tx| plan.step(tx, (max - done).min(INDEX_BATCH)))? {
                Some(bytes) => done += bytes,
                None => break,
            }
        }
        Ok(done)
    }
}

fn check_request(ctx: &RequestCtx) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(Error::new(
            Code::Cancelled,
            "the call was cancelled while indexing",
        ));
    }
    if ctx.remaining() == Some(Duration::ZERO) {
        return Err(Error::new(
            Code::Timeout,
            "the call timed out while indexing. The work is kept, so try again",
        ));
    }
    Ok(())
}

fn no_source(id: SourceId) -> Error {
    Error::new(
        Code::NotFound,
        format!("there is no source {id}. It may have been purged. List sources with `sort: \"timeline\"`"),
    )
}

impl Store for SqliteStore {
    fn commit(&self, ctx: &RequestCtx, batch: WriteBatch) -> Result<Committed> {
        let mut out = self.write(|tx| commit::write(tx, ctx, &batch, &self.limits))?;
        for (stored, _) in out
            .sources
            .iter_mut()
            .zip(&batch.sources)
            .filter(|(s, n)| s.pending && n.index_now)
        {
            // The rows are stored. If indexing fails now, the next reader does it and reports the problem.
            let _ = self.index_source(ctx, stored);
        }
        Ok(out)
    }

    fn index_pending(&self, max_bytes: u64) -> Result<u64> {
        let mut left = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        while left > 0 {
            let next = self.with(|conn| {
                let sql = "SELECT id FROM blobs WHERE ready = 0 ORDER BY id LIMIT 1";
                Ok(conn.prepare_cached(sql)?.query_row([], |r| r.get(0)).optional()?)
            })?;
            let Some(blob) = next else { break };
            left = left.saturating_sub(self.index(blob, left, || Ok(()))?);
        }
        self.with(|conn| {
            db::trim_log(conn, &self.path, Trim::Idle);
            let sql = "SELECT coalesce(sum(bytes - indexed), 0) FROM blobs WHERE ready = 0";
            Ok(to_u64(conn.prepare_cached(sql)?.query_row([], |r| r.get(0))?))
        })
    }

    fn search(
        &self,
        ctx: &RequestCtx,
        query: &str,
        filter: &Filter,
        offset: u64,
        limit: usize,
    ) -> Result<SearchPage> {
        let view = View::new(ctx, filter.scope);
        let waiting = self.read_with(|conn| match Rows::of(conn, filter)? {
            Rows::Events(_) => Ok(Vec::new()),
            Rows::Sources(named) => search::waiting(conn, &view, &named),
        })?;
        for blob in waiting {
            self.index(blob, usize::MAX, || check_request(ctx))?;
        }
        self.read_with(|conn| match Rows::of(conn, filter)? {
            Rows::Events(kind) => search::event_page(conn, &view, kind, query, offset, limit),
            Rows::Sources(named) => search::chunks(conn, &view, &named, query, offset, limit),
        })
    }

    fn excerpt(&self, sources: &[SourceId], query: &str, budget: usize) -> Result<String> {
        let texts = self.read_with(|conn| {
            let mut texts = Vec::new();
            for id in sources {
                let blob = conn
                    .prepare_cached("SELECT blob FROM sources WHERE id = ?1")?
                    .query_row([id.0], |r| r.get(0))
                    .optional()?;
                if let Some(blob) = blob {
                    texts.push(blob::load(conn, blob)?);
                }
            }
            Ok(texts)
        })?;
        Ok(snippet::excerpt(&texts, &query::parse(query), budget))
    }

    fn find_source(&self, ctx: &RequestCtx, filter: &Filter) -> Result<Option<SourceId>> {
        let view = View::new(ctx, filter.scope);
        self.read_with(|conn| match Rows::of(conn, filter)? {
            Rows::Events(_) => Ok(None),
            Rows::Sources(named) => {
                let found = named.select(conn, &view, "id", "ORDER BY id DESC LIMIT 1", &[], |r| r.get(0))?;
                Ok(found.first().copied().map(SourceId))
            }
        })
    }

    fn read(&self, ctx: &RequestCtx, source: SourceId, offset: u64, max: usize) -> Result<TextPage> {
        let (page, has_key) = self.read_with(|conn| {
            let row: Option<(i64, String, bool, i64)> = conn
                .prepare_cached(
                    "SELECT s.blob, s.label, s.key IS NOT NULL, b.bytes
                     FROM sources s JOIN blobs b ON b.id = s.blob WHERE s.id = ?1",
                )?
                .query_row([source.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            let (blob, label, has_key, total) = row.ok_or_else(|| no_source(source))?;
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            if start > to_usize(total) {
                return Err(Error::invalid(format!(
                    "offset {offset} is past the end of {source}, which has {total} bytes"
                ))
                .into());
            }
            // The longest code point has four bytes, so a page is never empty before the end.
            let bytes = if max == 0 {
                Vec::new()
            } else {
                blob::range(conn, blob, start, max.max(4))?
            };
            let text = cut_page(&bytes, max).ok_or_else(|| {
                Error::invalid(format!(
                    "offset {offset} is inside a character. Use the offset of a `More:` line"
                ))
            })?;
            let page = TextPage {
                source,
                label,
                text,
                offset,
                total: to_u64(total),
            };
            Ok((page, has_key))
        })?;
        // A longer read was for the program itself and did not reach the agent's context.
        if has_key && ctx.session.is_known() && max <= OUTPUT_CAP && !page.text.is_empty() {
            let _ = self.page_in(&ctx.session, &page);
        }
        Ok(page)
    }

    fn timeline(
        &self,
        ctx: &RequestCtx,
        filter: &Filter,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Vec<TimelineRow>> {
        let view = View::new(ctx, filter.scope);
        let with_events =
            filter.only.is_empty() && filter.source.as_deref().is_none_or(|s| s.trim().is_empty());
        self.read_with(|conn| {
            journal::timeline(conn, &view, &Rows::of(conn, filter)?, with_events, after, limit)
        })
    }

    fn event(&self, seq: i64) -> Result<Option<Event>> {
        self.read_with(|conn| journal::event(conn, seq))
    }

    fn session_events(&self, session: &SessionId) -> Result<Vec<Event>> {
        self.read_with(|conn| journal::of_session(conn, session))
    }

    fn latest_event(&self, session: &SessionId, kind: EventKind, key: Option<&str>) -> Result<Option<Event>> {
        self.read_with(|conn| journal::latest(conn, session, kind, key))
    }

    fn session_since(&self, ctx: &RequestCtx, since_ms: i64) -> Result<Option<SessionId>> {
        self.read_with(|conn| journal::session_since(conn, ctx.agent, &commit::worktree(ctx), since_ms))
    }

    fn search_events(
        &self,
        ctx: &RequestCtx,
        query: &str,
        scope: Scope,
        kinds: &[EventKind],
        limit: usize,
    ) -> Result<Vec<Event>> {
        let view = View::new(ctx, scope);
        self.read_with(|conn| {
            let found = search::events(conn, &view, query, kinds, 0, limit)?;
            let mut out = Vec::with_capacity(found.rows.len());
            for seq in found.rows {
                out.extend(journal::event(conn, seq)?);
            }
            Ok(out)
        })
    }

    fn take_compaction_pending(&self, session: &SessionId) -> Result<bool> {
        self.with(|conn| {
            // Nearly always there is nothing to take, so look before asking for the write lock.
            let pending = conn
                .prepare_cached("SELECT compaction_pending FROM sessions WHERE session = ?1")?
                .query_row([session.as_str()], |r| r.get(0))
                .optional()?;
            if pending != Some(true) {
                return Ok(false);
            }
            let sql =
                "UPDATE sessions SET compaction_pending = 0 WHERE session = ?1 AND compaction_pending = 1";
            Ok(conn.prepare_cached(sql)?.execute([session.as_str()])? == 1)
        })
    }

    fn recall_state(&self, session: &SessionId) -> Result<(bool, Vec<i64>)> {
        self.read_with(|conn| {
            let compacted = conn
                .prepare_cached("SELECT compacted FROM sessions WHERE session = ?1")?
                .query_row([session.as_str()], |r| r.get(0))
                .optional()?;
            let rows = conn
                .prepare_cached("SELECT seq FROM recalled WHERE session = ?1 ORDER BY seq")?
                .query_map([session.as_str()], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((compacted.unwrap_or(false), rows))
        })
    }

    fn lost_bet(&self, session: &SessionId, key: &str) -> Result<bool> {
        self.read_with(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT s.id, b.bytes, p.first, p.past FROM sources s JOIN blobs b ON b.id = s.blob
                 JOIN page_ins p ON p.session = s.session AND p.source = s.id
                 WHERE s.session = ?1 AND s.key = ?2 ORDER BY s.id, p.first",
            )?;
            let mut rows = statement.query(params![session.as_str(), key])?;
            let (mut source, mut covered, mut past) = (0, 0, 0);
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                if id != source {
                    (source, covered, past) = (id, 0, 0);
                }
                let (bytes, first, end): (i64, i64, i64) = (r.get(1)?, r.get(2)?, r.get(3)?);
                covered += (end - first.max(past)).max(0);
                past = past.max(end);
                if covered * 2 > bytes {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    fn purge(&self, ctx: &RequestCtx, what: Purge) -> Result<Purged> {
        self.with(|conn| purge::purge(conn, &ctx.session, what))
    }

    fn usage(&self, ctx: &RequestCtx) -> Result<UsageReport> {
        self.read_with(|conn| usage::report(conn, ctx))
    }

    fn health(&self, deep: bool) -> Result<Health> {
        let bytes = [self.path.clone(), sibling(&self.path, "-wal")];
        let bytes = bytes
            .iter()
            .filter_map(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        self.read_with(|conn| {
            let count = |sql: &str| conn.query_row(sql, [], |r| r.get(0)).map(to_u64);
            // Rows that only a hook writes.
            let last_hook = conn
                .prepare(
                    "SELECT agent, max(at_ms) FROM (
                       SELECT agent, at_ms FROM events WHERE kind <> 'index'
                       UNION ALL SELECT agent, at_ms FROM sources WHERE origin = 'host_tool'
                     ) GROUP BY agent ORDER BY agent",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Health {
                sqlite_version: rusqlite::version().to_owned(),
                schema: schema::version(conn)?,
                expected_schema: schema::SCHEMA,
                integrity_problem: if deep { db::integrity(conn)? } else { None },
                sources: count("SELECT count(*) FROM sources")?,
                chunks: count("SELECT coalesce(sum(chunks), 0) FROM blobs")?,
                pending: count("SELECT count(*) FROM blobs WHERE ready = 0")?,
                events: count("SELECT count(*) FROM events")?,
                bytes,
                last_hook,
            })
        })
    }

    fn recordings(&self, limit: usize) -> Result<Vec<StoredRecording>> {
        self.read_with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, at_ms, session, agent, entry, program, extractor, transcript, effective
                 FROM recordings ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map([to_i64(limit)], |r| {
                let Ok(agent) = r.get::<_, String>(3)?.parse::<AgentId>() else {
                    return Ok(None);
                };
                Ok(Some(StoredRecording {
                    id: r.get(0)?,
                    at_ms: r.get(1)?,
                    session: SessionId(r.get(2)?),
                    agent,
                    recording: Recording {
                        entry: r.get(4)?,
                        program: r.get(5)?,
                        extractor: r.get(6)?,
                        transcript: r.get(7)?,
                        effective: r.get(8)?,
                    },
                }))
            })?;
            Ok(rows
                .filter_map(Result::transpose)
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    fn close(&self) {
        let Some(open) = lock(&self.open).take() else {
            return;
        };
        if self.check_file().is_ok() {
            db::trim_log(&open.conn, &self.path, Trim::Close);
        }
    }
}

impl SqliteStore {
    fn index_source(&self, ctx: &RequestCtx, stored: &mut cm_core::store::StoredSource) -> Result<()> {
        let blob = self.with(|conn| {
            let sql = "SELECT blob FROM sources WHERE id = ?1";
            Ok(conn.prepare_cached(sql)?.query_row([stored.id.0], |r| r.get(0))?)
        })?;
        self.index(blob, usize::MAX, || check_request(ctx))?;
        (stored.chunks, stored.pending) = self.with(|conn| commit::progress(conn, blob))?;
        Ok(())
    }

    /// Remember which part of a replaced output the agent has read (HK-7).
    fn page_in(&self, session: &SessionId, page: &TextPage) -> Result<()> {
        let first = i64::try_from(page.offset).unwrap_or(i64::MAX);
        let past = first.saturating_add(to_i64(page.text.len()));
        self.write(|tx| {
            tx.prepare_cached(
                "INSERT INTO page_ins(session, source, first, past) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT DO UPDATE SET past = max(past, excluded.past)",
            )?
            .execute(params![session.as_str(), page.source.0, first, past])?;
            Ok(())
        })
    }
}

/// The text in `bytes`, at most `max` bytes but at least one character. `None` when it starts inside one.
fn cut_page(bytes: &[u8], max: usize) -> Option<String> {
    let whole = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => std::str::from_utf8(bytes.get(..e.valid_up_to())?).ok()?,
    };
    let first = whole.chars().next().map_or(0, char::len_utf8);
    if first == 0 && !bytes.is_empty() {
        return None;
    }
    Some(prefix(whole, max.max(first)).to_owned())
}
