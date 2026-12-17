//! Writing one event or call, and the session state that goes with it.

use rusqlite::{OptionalExtension as _, Transaction, params};

use cm_core::RequestCtx;
use cm_core::config::PolicyConfig;
use cm_core::consts::{INDEX_BATCH, SYNC_INDEX_MAX};
use cm_core::context::SessionId;
use cm_core::policy::Recording;
use cm_core::store::{
    Committed, EventKind, NewEvent, NewSource, Origin, SourceId, StoredSource, Usage, WriteBatch,
};

use crate::blob::{self, Plan, to_i64, to_u64};
use crate::db::Sql;
use crate::words::indexable;

/// Labels that name journal rows (IX-6).
pub const RESERVED: [EventKind; 2] = [EventKind::Decision, EventKind::Prompt];

/// Columns that every row of a request shares.
struct Who<'a> {
    session: &'a str,
    worktree: String,
    agent: &'static str,
    at_ms: i64,
}

/// Write `batch`. Texts over [`SYNC_INDEX_MAX`] stay waiting, also those with `index_now`.
pub fn write(
    tx: &Transaction<'_>,
    ctx: &RequestCtx,
    batch: &WriteBatch,
    limits: &PolicyConfig,
) -> Sql<Committed> {
    let who = Who {
        session: ctx.session.as_str(),
        worktree: worktree(ctx),
        agent: ctx.agent.as_str(),
        at_ms: ctx.now_ms,
    };
    let mut out = Committed::default();
    let mut room = INDEX_BATCH;
    for new in &batch.sources {
        out.sources.push(source(tx, &who, new, &mut room)?);
    }
    let needs_turn = !batch.events.is_empty() || !batch.usage.is_empty();
    let start = if needs_turn { turn(tx, who.session)? } else { 0 };
    let mut now = start;
    for new in &batch.events {
        now += i64::from(new.kind == EventKind::Prompt);
        out.events.push(event(tx, &who, new, now)?);
    }
    if now != start {
        tx.prepare_cached(
            "INSERT INTO sessions(session, turn) VALUES(?1, ?2) ON CONFLICT(session) DO UPDATE SET turn = ?2",
        )?
        .execute(params![who.session, now])?;
    }
    usage(tx, &who, ctx.call_id.as_deref(), now, &batch.usage)?;
    if limits.record {
        recordings(tx, &who, &batch.recordings, limits)?;
    }
    compaction(tx, &ctx.session, batch)?;
    Ok(out)
}

pub fn worktree(ctx: &RequestCtx) -> String {
    ctx.project.worktree.to_string_lossy().into_owned()
}

fn source(tx: &Transaction<'_>, who: &Who<'_>, new: &NewSource, room: &mut usize) -> Sql<StoredSource> {
    let mut label = new.label.clone();
    if RESERVED.iter().any(|r| r.as_str() == label.trim()) {
        label = format!("{} (user)", label.trim());
    }
    let stored = blob::put(tx, &new.text, new.format)?;
    if new.text.len() <= SYNC_INDEX_MAX.min(*room) {
        let plan = (!stored.existed).then(|| Plan::new(stored.id, &new.text, new.format));
        if let Some(plan) = plan {
            *room -= new.text.len();
            plan.step(tx, usize::MAX)?;
        }
    }
    if new.replace_label {
        tx.prepare_cached("UPDATE sources SET active = 0 WHERE label = ?1 AND worktree = ?2 AND active = 1")?
            .execute(params![label, who.worktree])?;
    }
    tx.prepare_cached(
        "INSERT INTO sources(blob, label, session, worktree, agent, origin, key, at_ms)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        stored.id,
        label,
        who.session,
        who.worktree,
        who.agent,
        origin_name(new.origin),
        new.key,
        who.at_ms,
    ])?;
    let id = SourceId(tx.last_insert_rowid());
    let (chunks, pending) = progress(tx, stored.id)?;
    Ok(StoredSource {
        id,
        label,
        bytes: new.text.len() as u64,
        chunks,
        pending,
        unchanged: stored.existed,
    })
}

/// Chunks of a blob, zero while it waits, and whether it waits.
pub fn progress(conn: &rusqlite::Connection, blob: i64) -> Sql<(u64, bool)> {
    Ok(conn
        .prepare_cached("SELECT iif(ready, chunks, 0), NOT ready FROM blobs WHERE id = ?1")?
        .query_row([blob], |r| Ok((to_u64(r.get(0)?), r.get(1)?)))?)
}

fn turn(tx: &Transaction<'_>, session: &str) -> Sql<i64> {
    let turn = tx
        .prepare_cached("SELECT turn FROM sessions WHERE session = ?1")?
        .query_row([session], |r| r.get(0))
        .optional()?;
    Ok(turn.unwrap_or(0))
}

fn event(tx: &Transaction<'_>, who: &Who<'_>, new: &NewEvent, turn: i64) -> Sql<i64> {
    tx.prepare_cached(
        "INSERT INTO events(session, worktree, agent, turn, at_ms, kind, ok, exit_code, tool, key, body)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?
    .execute(params![
        who.session,
        who.worktree,
        who.agent,
        turn,
        who.at_ms,
        new.kind.as_str(),
        new.ok,
        new.exit_code,
        new.tool,
        new.key,
        new.body,
    ])?;
    let seq = tx.last_insert_rowid();
    if new.kind != EventKind::Question {
        tx.prepare_cached("INSERT INTO event_words(rowid, key, body) VALUES(?1, ?2, ?3)")?
            .execute(params![seq, indexable(&new.key), indexable(&new.body)])?;
    }
    Ok(seq)
}

/// A call is counted once (ST-3). The turn is part of its identity, because some hosts number calls from one again
/// after a restart, while a repeated report of a call comes within its turn.
fn usage(tx: &Transaction<'_>, who: &Who<'_>, call_id: Option<&str>, turn: i64, rows: &[Usage]) -> Sql<()> {
    if rows.is_empty() {
        return Ok(());
    }
    if let Some(id) = call_id {
        let seen: bool = tx
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM usage WHERE session = ?1 AND call_id = ?2 AND turn = ?3)",
            )?
            .query_row(params![who.session, id, turn], |r| r.get(0))?;
        if seen {
            return Ok(());
        }
    }
    let mut insert = tx.prepare_cached(
        "INSERT INTO usage(session, turn, call_id, agent, tool, produced, returned, at_ms)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for row in rows {
        let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        insert.execute(params![
            who.session,
            turn,
            call_id,
            who.agent,
            row.tool,
            count(row.produced),
            count(row.returned),
            who.at_ms,
        ])?;
    }
    Ok(())
}

/// Add recordings and drop the oldest ones over the limits (PO-5). The totals are kept in a row of their own, so a
/// hook does not count thousands of rows.
fn recordings(tx: &Transaction<'_>, who: &Who<'_>, new: &[Recording], limits: &PolicyConfig) -> Sql<()> {
    if new.is_empty() {
        return Ok(());
    }
    let (mut runs, mut bytes): (i64, i64) = tx
        .prepare_cached("SELECT runs, bytes FROM recording_totals")?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    for r in new {
        let size = to_i64(r.entry.len() + r.program.len() + r.transcript.len() + r.effective.len());
        tx.prepare_cached(
            "INSERT INTO recordings(at_ms, session, agent, bytes, entry, program, extractor, transcript, effective)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            who.at_ms,
            who.session,
            who.agent,
            size,
            r.entry,
            r.program,
            r.extractor,
            r.transcript,
            r.effective,
        ])?;
        runs += 1;
        bytes += size;
    }
    let keep_bytes = i64::try_from(limits.keep_bytes).unwrap_or(i64::MAX);
    while runs > i64::from(limits.keep_runs) || bytes > keep_bytes {
        let (id, size): (i64, i64) = tx
            .prepare_cached("SELECT id, bytes FROM recordings ORDER BY id LIMIT 1")?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        tx.prepare_cached("DELETE FROM recordings WHERE id = ?1")?
            .execute([id])?;
        runs -= 1;
        bytes -= size;
    }
    tx.prepare_cached("UPDATE recording_totals SET runs = ?1, bytes = ?2")?
        .execute([runs, bytes])?;
    Ok(())
}

/// Compaction flags and injected rows (CS-7, CS-8). Nothing is injected for an unknown session, so it has none.
fn compaction(tx: &Transaction<'_>, session: &SessionId, batch: &WriteBatch) -> Sql<()> {
    if !session.is_known() {
        return Ok(());
    }
    if batch.set_compaction_pending || batch.set_compacted {
        // `set_compacted` means that the block was delivered, which also settles an earlier pending flag.
        tx.prepare_cached(
            "INSERT INTO sessions(session, compaction_pending, compacted) VALUES(?1, ?2, 1)
             ON CONFLICT(session) DO UPDATE SET compaction_pending = ?2, compacted = 1",
        )?
        .execute(params![session.as_str(), batch.set_compaction_pending])?;
        tx.prepare_cached("DELETE FROM recalled WHERE session = ?1")?
            .execute([session.as_str()])?;
    }
    for seq in &batch.recalled {
        tx.prepare_cached("INSERT OR IGNORE INTO recalled(session, seq) VALUES(?1, ?2)")?
            .execute(params![session.as_str(), seq])?;
    }
    Ok(())
}

fn origin_name(origin: Origin) -> &'static str {
    match origin {
        Origin::Index => "index",
        Origin::Exec => "exec",
        Origin::HostTool => "host_tool",
        Origin::Report => "report",
    }
}
