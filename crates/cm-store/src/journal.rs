//! Reading journal rows, and the timeline that merges them with sources.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension as _, Row, ToSql, named_params};

use cm_core::AgentId;
use cm_core::context::SessionId;
use cm_core::store::{Cursor, Event, EventKind, TimelineRow};

use crate::blob::to_i64;
use crate::db::Sql;
use crate::scope::{IN_SCOPE, Rows, View};

const ALL_KINDS: [EventKind; 7] = [
    EventKind::Prompt,
    EventKind::Edit,
    EventKind::Command,
    EventKind::ToolError,
    EventKind::Index,
    EventKind::Decision,
    EventKind::Question,
];

/// SQL condition on `kind` with the parameter `:kinds`.
pub const KINDS: &str = "kind IN (SELECT value FROM json_each(:kinds))";

const COLUMNS: &str = "seq, session, worktree, agent, turn, at_ms, kind, key, body, ok, exit_code, tool";

/// Longest first line in a timeline row.
const LINE_MAX: i64 = 200;

/// JSON array for `:kinds`. Questions are left out unless asked for, because they are never shown.
pub fn kind_list(kinds: &[EventKind]) -> String {
    let shown = ALL_KINDS.into_iter().filter(|k| match kinds {
        [] => *k != EventKind::Question,
        kinds => kinds.contains(k),
    });
    let names: Vec<String> = shown.map(|k| format!("\"{}\"", k.as_str())).collect();
    format!("[{}]", names.join(","))
}

/// `None` for a row of a kind or agent that this version does not know.
fn read(r: &Row<'_>) -> rusqlite::Result<Option<Event>> {
    let kind: String = r.get(6)?;
    let agent: String = r.get(3)?;
    let kind = ALL_KINDS.into_iter().find(|k| k.as_str() == kind);
    let (Some(kind), Ok(agent)) = (kind, agent.parse::<AgentId>()) else {
        return Ok(None);
    };
    Ok(Some(Event {
        seq: r.get(0)?,
        session: SessionId(r.get(1)?),
        worktree: r.get(2)?,
        agent,
        turn: r.get(4)?,
        at_ms: r.get(5)?,
        kind,
        key: r.get(7)?,
        body: r.get(8)?,
        ok: r.get(9)?,
        exit_code: r.get(10)?,
        tool: r.get(11)?,
    }))
}

pub fn event(conn: &Connection, seq: i64) -> Sql<Option<Event>> {
    let sql = format!("SELECT {COLUMNS} FROM events WHERE seq = ?1");
    let row = conn.prepare_cached(&sql)?.query_row([seq], read).optional()?;
    Ok(row.flatten())
}

pub fn of_session(conn: &Connection, session: &SessionId) -> Sql<Vec<Event>> {
    let sql = format!("SELECT {COLUMNS} FROM events WHERE session = ?1 ORDER BY seq");
    let mut statement = conn.prepare_cached(&sql)?;
    let rows = statement.query_map([session.as_str()], read)?;
    Ok(rows.filter_map(Result::transpose).collect::<Result<_, _>>()?)
}

/// The newest row of a kind, with `key` when one is given.
pub fn latest(
    conn: &Connection,
    session: &SessionId,
    kind: EventKind,
    key: Option<&str>,
) -> Sql<Option<Event>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM events WHERE session = ?1 AND kind = ?2 AND (?3 IS NULL OR key = ?3)
         ORDER BY seq DESC LIMIT 1"
    );
    let row = conn
        .prepare_cached(&sql)?
        .query_row((session.as_str(), kind.as_str(), key), read)
        .optional()?;
    Ok(row.flatten())
}

/// See `Store::session_since`.
pub fn session_since(
    conn: &Connection,
    agent: AgentId,
    worktree: &str,
    since: i64,
) -> Sql<Option<SessionId>> {
    let sql = "SELECT session, at_ms FROM events WHERE agent = ?1 AND worktree = ?2 AND session <> ''
               ORDER BY seq DESC";
    let mut active = BTreeSet::new();
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query((agent.as_str(), worktree))?;
    while let Some(row) = rows.next()? {
        if row.get::<_, i64>(1)? < since {
            break;
        }
        active.insert(row.get::<_, String>(0)?);
    }
    if active.len() > 1 {
        let first = "SELECT at_ms FROM events WHERE session = ?1 ORDER BY seq LIMIT 1";
        let mut statement = conn.prepare_cached(first)?;
        let mut began = BTreeSet::new();
        for session in active {
            if statement.query_row([&session], |r| r.get::<_, i64>(0))? >= since {
                began.insert(session);
            }
        }
        active = began;
    }
    let only = active.len() == 1;
    Ok(active.pop_first().filter(|_| only).map(SessionId))
}

/// Rows after `after`, oldest first (SE-7). Ranks of sources are even and those of journal rows odd, so no two rows
/// share a cursor.
pub fn timeline(
    conn: &Connection,
    view: &View<'_>,
    rows: &Rows,
    with_events: bool,
    after: Option<Cursor>,
    limit: usize,
) -> Sql<Vec<TimelineRow>> {
    let after = after.unwrap_or(Cursor {
        at_ms: i64::MIN,
        rank: 0,
    });
    let mut out = Vec::new();
    if let Rows::Sources(named) = rows {
        let tail = "AND (at_ms, id * 2) > (:at_ms, :rank) ORDER BY at_ms, id LIMIT :limit";
        let columns = "at_ms, id, label, (SELECT head FROM blobs WHERE blobs.id = sources.blob)";
        let extra: [(&str, &dyn ToSql); 3] = [
            (":at_ms", &after.at_ms),
            (":rank", &after.rank),
            (":limit", &to_i64(limit)),
        ];
        out = named.select(conn, view, columns, tail, &extra, |r| {
            let id: i64 = r.get(1)?;
            Ok(TimelineRow {
                cursor: Cursor {
                    at_ms: r.get(0)?,
                    rank: id * 2,
                },
                label: r.get(2)?,
                handle: format!("s{id}"),
                first_line: r.get(3)?,
            })
        })?;
    }
    let kinds = match rows {
        Rows::Events(kind) => kind_list(&[*kind]),
        Rows::Sources(_) if with_events => kind_list(&[]),
        Rows::Sources(_) => return Ok(out),
    };
    let sql = format!(
        "SELECT at_ms, seq, kind, substr(iif(body = '', key, body), 1, {LINE_MAX}) FROM events
         WHERE {IN_SCOPE} AND {KINDS} AND (at_ms, seq * 2 + 1) > (:at_ms, :rank)
         ORDER BY at_ms, seq LIMIT :limit"
    );
    let mut statement = conn.prepare_cached(&sql)?;
    let events = statement.query_map(
        named_params! {
            ":session": view.session, ":worktree": view.worktree, ":scope": view.scope, ":kinds": kinds,
            ":at_ms": after.at_ms, ":rank": after.rank, ":limit": to_i64(limit),
        },
        |r| {
            let seq: i64 = r.get(1)?;
            Ok(TimelineRow {
                cursor: Cursor {
                    at_ms: r.get(0)?,
                    rank: seq * 2 + 1,
                },
                label: r.get(2)?,
                handle: format!("#{seq}"),
                first_line: cm_core::text::first_line(&r.get::<_, String>(3)?).to_owned(),
            })
        },
    )?;
    for row in events {
        out.push(row?);
    }
    out.sort_by_key(|r| r.cursor);
    out.truncate(limit);
    Ok(out)
}
