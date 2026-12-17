//! Deleting rows from every table and index (PU-1).

use std::time::Duration;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use cm_core::context::SessionId;
use cm_core::store::{Purge, Purged};

use crate::blob;
use crate::db::{self, Sql};

/// Pages of an index that one transaction merges.
const MERGE_PAGES: i32 = 500;
const LOG_WAIT: Duration = Duration::from_millis(250);

pub fn purge(conn: &mut Connection, session: &SessionId, what: Purge) -> Sql<Purged> {
    // Deleted text is overwritten and not only unlinked.
    conn.execute_batch("PRAGMA secure_delete = ON")?;
    let done = transaction(conn, session, what);
    // Single words of deleted rows stay in an index until its parts are merged.
    if done.is_ok() && what != Purge::Project {
        for index in ["words", "trigrams", "event_words"] {
            let _ = merge(conn, index);
        }
    }
    conn.execute_batch("PRAGMA secure_delete = OFF")?;
    let done = done?;
    // Best effort: give the space back, and get the deleted text out of the log. Waiting for readers of the log holds
    // up writers, so this takes only a moment.
    let _ = conn.busy_timeout(LOG_WAIT);
    if what == Purge::Project {
        let _ = conn.execute_batch("VACUUM");
    }
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    db::wait_for_others(conn)?;
    Ok(done)
}

/// The same as the command `optimize`, in steps. In one step, a large index would keep all others from writing for
/// seconds.
fn merge(conn: &Connection, index: &str) -> Sql<()> {
    let sql = format!("INSERT INTO {index}({index}, rank) VALUES('merge', ?1)");
    let mut step = conn.prepare(&sql)?;
    // A negative number starts the merge of all parts. Fewer than two changes mean that nothing is left to do.
    let mut pages = -MERGE_PAGES;
    loop {
        let before = conn.total_changes();
        step.execute([pages])?;
        if conn.total_changes() - before < 2 {
            return Ok(());
        }
        pages = MERGE_PAGES;
        db::let_others_write();
    }
}

fn transaction(conn: &mut Connection, session: &SessionId, what: Purge) -> Sql<Purged> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let done = match what {
        Purge::Project => everything(&tx)?,
        Purge::Session => of_session(&tx, session.as_str())?,
        Purge::Source(id) => Purged {
            sources: sources(&tx, "id = ?1", &id.0)?,
            ..Purged::default()
        },
    };
    tx.commit()?;
    Ok(done)
}

/// Delete sources first and then the texts that nothing uses any more.
fn sources(tx: &Transaction<'_>, condition: &str, value: &dyn rusqlite::ToSql) -> Sql<u64> {
    let rows: Vec<(i64, i64)> = tx
        .prepare(&format!("SELECT id, blob FROM sources WHERE {condition}"))?
        .query_map([value], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, _) in &rows {
        tx.prepare_cached("DELETE FROM page_ins WHERE source = ?1")?
            .execute([id])?;
        tx.prepare_cached("DELETE FROM sources WHERE id = ?1")?
            .execute([id])?;
    }
    let mut blobs: Vec<i64> = rows.iter().map(|(_, blob)| *blob).collect();
    blobs.sort_unstable();
    blobs.dedup();
    blob::drop_unused(tx, &blobs)?;
    Ok(rows.len() as u64)
}

fn of_session(tx: &Transaction<'_>, session: &str) -> Sql<Purged> {
    let sources = sources(tx, "session = ?1", &session)?;
    let events: Vec<i64> = tx
        .prepare("SELECT seq FROM events WHERE session = ?1")?
        .query_map([session], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for seq in &events {
        tx.prepare_cached("DELETE FROM event_words WHERE rowid = ?1")?
            .execute([seq])?;
    }
    tx.execute("DELETE FROM events WHERE session = ?1", [session])?;
    let recordings = tx.execute("DELETE FROM recordings WHERE session = ?1", [session])?;
    tx.execute(
        "UPDATE recording_totals SET (runs, bytes) = (SELECT count(*), total(bytes) FROM recordings)",
        [],
    )?;
    for table in ["usage", "sessions", "recalled", "page_ins"] {
        tx.execute(&format!("DELETE FROM {table} WHERE session = ?1"), [session])?;
    }
    Ok(Purged {
        sources,
        events: events.len() as u64,
        recordings: recordings as u64,
    })
}

/// Empties all tables. The counters of handles and row numbers stay, so that none is used again.
fn everything(tx: &Transaction<'_>) -> Sql<Purged> {
    let done = Purged {
        sources: tx.execute("DELETE FROM sources", [])? as u64,
        events: tx.execute("DELETE FROM events", [])? as u64,
        recordings: tx.execute("DELETE FROM recordings", [])? as u64,
    };
    for table in [
        "blobs",
        "blob_text",
        "chunks",
        "lexicon",
        "vocabulary",
        "usage",
        "sessions",
        "recalled",
        "page_ins",
    ] {
        tx.execute(&format!("DELETE FROM {table}"), [])?;
    }
    for index in ["words", "trigrams", "event_words"] {
        tx.execute(&format!("INSERT INTO {index}({index}) VALUES('delete-all')"), [])?;
    }
    tx.execute("UPDATE recording_totals SET runs = 0, bytes = 0", [])?;
    Ok(done)
}
