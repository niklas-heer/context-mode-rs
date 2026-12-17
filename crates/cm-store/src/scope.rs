//! Which rows a request may see.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension as _, Row, ToSql};

use cm_core::RequestCtx;
use cm_core::store::{EventKind, Filter, Scope, SourceId};

use crate::commit::{RESERVED, worktree};
use crate::db::Sql;

/// SQL condition on `session` and `worktree`, with the parameters `:session`, `:worktree` and `:scope`.
pub const IN_SCOPE: &str =
    "(:scope = 2 OR (:scope = 1 AND worktree = :worktree) OR (:scope = 0 AND session = :session))";
/// 0 for the current session, 1 for the current worktree, 2 for the rest (SE-2).
pub const TIER: &str = "CASE WHEN session = :session THEN 0 WHEN worktree = :worktree THEN 1 ELSE 2 END";

pub struct View<'a> {
    pub session: &'a str,
    pub worktree: String,
    pub scope: i64,
}

impl<'a> View<'a> {
    pub fn new(ctx: &'a RequestCtx, scope: Scope) -> Self {
        Self {
            session: ctx.session.as_str(),
            worktree: worktree(ctx),
            scope: match scope {
                Scope::Session => 0,
                Scope::Worktree => 1,
                Scope::Project => 2,
            },
        }
    }
}

/// The rows that a filter names.
pub enum Rows {
    /// Journal rows of one kind (SE-9).
    Events(EventKind),
    Sources(Named),
}

/// Condition on sources: a handle, a label or neither, and an explicit list.
pub struct Named {
    handle: Option<i64>,
    label: Option<String>,
    /// JSON array, or `None` for all.
    only: Option<String>,
}

/// SQL condition on `sources` with the parameters `:handle`, `:label` and `:only`. A retired source is found only
/// by its handle or through the explicit list.
const NAMED: &str = "(:handle IS NULL OR id = :handle) AND (:label IS NULL OR label = :label)
  AND (:only IS NULL OR id IN (SELECT value FROM json_each(:only)))
  AND (active = 1 OR :handle IS NOT NULL OR :only IS NOT NULL)";

pub fn parse_handle(name: &str) -> Option<i64> {
    let digits = name.strip_prefix('s')?;
    digits
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| digits.parse().ok())?
}

impl Named {
    /// A name like `s12` is a handle when that source exists, and a label otherwise.
    fn new(conn: &Connection, name: Option<&str>, only: &[SourceId]) -> Sql<Self> {
        let mut handle = name.and_then(parse_handle);
        if let Some(id) = handle {
            let exists = conn
                .prepare_cached("SELECT 1 FROM sources WHERE id = ?1")?
                .query_row([id], |_| Ok(()))
                .optional()?;
            handle = exists.map(|()| id);
        }
        let ids: Vec<String> = only.iter().map(|id| id.0.to_string()).collect();
        Ok(Self {
            label: name.filter(|_| handle.is_none()).map(str::to_owned),
            handle,
            only: (!ids.is_empty()).then(|| format!("[{}]", ids.join(","))),
        })
    }

    /// Run `SELECT <columns>, <tier> FROM sources` with scope and filter. `tail` follows the conditions, and `extra`
    /// holds its parameters.
    pub fn select<T>(
        &self,
        conn: &Connection,
        view: &View<'_>,
        columns: &str,
        tail: &str,
        extra: &[(&str, &dyn ToSql)],
        row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Sql<Vec<T>> {
        let sql =
            format!("SELECT {columns}, {TIER} AS tier FROM sources WHERE {IN_SCOPE} AND {NAMED} {tail}");
        let mut params: Vec<(&str, &dyn ToSql)> = vec![
            (":session", &view.session),
            (":worktree", &view.worktree),
            (":scope", &view.scope),
            (":handle", &self.handle),
            (":label", &self.label),
            (":only", &self.only),
        ];
        params.extend(extra);
        let mut statement = conn.prepare_cached(&sql)?;
        let rows = statement.query_map(params.as_slice(), row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

impl Rows {
    pub fn of(conn: &Connection, filter: &Filter) -> Sql<Self> {
        let name = filter.source.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let reserved = RESERVED.into_iter().find(|r| name == Some(r.as_str()));
        match reserved.filter(|_| filter.only.is_empty()) {
            Some(kind) => Ok(Self::Events(kind)),
            None => Ok(Self::Sources(Named::new(conn, name, &filter.only)?)),
        }
    }
}

/// The occurrence of a blob that a hit shows: the nearest one, and among those the newest.
#[derive(Debug, Clone, Copy)]
pub struct Occurrence {
    pub source: i64,
    pub tier: u8,
    pub at_ms: i64,
}

/// Sources in view, by blob, and their number.
pub fn occurrences(
    conn: &Connection,
    view: &View<'_>,
    named: &Named,
) -> Sql<(HashMap<i64, Occurrence>, u64)> {
    let rows = named.select(conn, view, "blob, id, at_ms", "", &[], |r| {
        let found = Occurrence {
            source: r.get(1)?,
            at_ms: r.get(2)?,
            tier: r.get(3)?,
        };
        Ok((r.get::<_, i64>(0)?, found))
    })?;
    let count = rows.len() as u64;
    let mut out: HashMap<i64, Occurrence> = HashMap::with_capacity(rows.len());
    for (blob, new) in rows {
        let rank = |o: &Occurrence| (std::cmp::Reverse(o.tier), o.at_ms, o.source);
        let best = out.entry(blob).or_insert(new);
        if rank(&new) > rank(best) {
            *best = new;
        }
    }
    Ok((out, count))
}
