//! `ctx_search` with `sort: "timeline"`: stored texts, journal rows and the agent's memory files by time (SE-7).

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::Path;

use cm_core::consts::OUTPUT_CAP;
use cm_core::files::open_regular;
use cm_core::store::{Cursor, EventKind, Filter, Scope, Store, TimelineRow};
use cm_core::{Error, Result};
use serde_json::{Map, Value, json};

use super::index::{allow, read_call};
use super::{Call, LABEL_MAX};
use crate::ToolReply;
use crate::text::{line, push_line, utc};

/// Rows read from the store at a time.
const ROWS: usize = 200;
/// Room for the `More:` line and the legend.
const FOOTER_ROOM: usize = 2_560;
/// Most matches taken into account when queries narrow the timeline.
const MATCHES: usize = 1_000;
/// Ranks of memory files start here, far above those of stored rows, so that equal times never mix them up.
const MEMORY_RANK: i64 = 1_000_000_000_000;
/// Most bytes read from one memory file.
const MEMORY_MAX: u64 = 1_048_576;

/// `<ms>` means strictly after that time. `<ms>.<rank>` continues after one row.
pub fn cursor(value: &Value) -> Result<Cursor> {
    let wrong =
        || Error::invalid("`after` must be epoch milliseconds, or the cursor of a `More:` line as a string");
    let text = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) if n.is_u64() => n.to_string(),
        _ => return Err(wrong()),
    };
    let (ms, rank) = match text.split_once('.') {
        Some((ms, rank)) => (ms, rank.parse().map_err(|_| wrong())?),
        None => (text.as_str(), i64::MAX),
    };
    let at_ms: i64 = ms.parse().map_err(|_| wrong())?;
    if at_ms < 0 || rank < 0 {
        return Err(wrong());
    }
    Ok(Cursor { at_ms, rank })
}

/// Zero, which some models send for every field they do not need.
pub fn is_start(cursor: Cursor) -> bool {
    cursor.at_ms == 0
}

pub fn run(
    call: &Call<'_>,
    words: &[&str],
    scope: Option<Scope>,
    source: Option<&str>,
    after: Option<Cursor>,
) -> Result<ToolReply> {
    let store = call.store()?;
    let reserved = source.is_some_and(|s| matches!(s, "decision" | "prompt"));
    let filter = match source {
        Some(source) if !reserved => call.find(store.as_ref(), source, scope)?.1,
        _ => Filter {
            scope: scope.unwrap_or_default(),
            source: source.map(ToOwned::to_owned),
            only: Vec::new(),
        },
    };
    let wanted = if words.is_empty() {
        None
    } else {
        Some(matching(call, store.as_ref(), words, &filter)?)
    };
    let mut memory = if source.is_none() && filter.scope != Scope::Session {
        memory_rows(call, words)
    } else {
        Vec::new()
    };
    memory.retain(|row| after.is_none_or(|a| row.cursor > a));

    let mut out = String::new();
    let mut last_shown = None;
    let mut from = after;
    loop {
        call.check_cancel()?;
        let mut rows = store.timeline(call.ctx, &filter, from, ROWS)?;
        let complete = rows.len() < ROWS;
        from = rows.last().map(|r| r.cursor).or(from);
        rows.retain(|r| wanted.as_ref().is_none_or(|w| w.contains(&r.handle)));
        let due = memory.partition_point(|m| complete || Some(m.cursor) <= from);
        rows.extend(memory.drain(..due));
        rows.sort_by_key(|r| r.cursor);
        for row in rows {
            let text = format_row(&row);
            if out.len() + text.len() + FOOTER_ROOM > OUTPUT_CAP {
                push_line(
                    &mut out,
                    &format!(
                        "More: {}",
                        more(call, words, &filter, last_shown.unwrap_or_default())
                    ),
                );
                push_line(&mut out, &legend(call));
                return Ok(ToolReply::text(out));
            }
            push_line(&mut out, &text);
            last_shown = Some(row.cursor);
        }
        if complete {
            break;
        }
    }
    if out.is_empty() {
        let later = if after.is_some() { " after that time" } else { "" };
        return Ok(ToolReply::text(format!(
            "Nothing is stored in scope {}{later}.",
            filter.scope.as_str()
        )));
    }
    push_line(&mut out, &legend(call));
    Ok(ToolReply::text(out))
}

fn format_row(row: &TimelineRow) -> String {
    let label = line(&row.label, LABEL_MAX);
    let first = line(&row.first_line, 160);
    let text = format!("{} {} {label}", utc(row.cursor.at_ms), line(&row.handle, 400));
    if first.is_empty() || first == label {
        text
    } else {
        format!("{text} | {first}")
    }
}

fn legend(call: &Call<'_>) -> String {
    format!(
        "Read a row: s<n> with {}, #<n> with {}.",
        call.next("ctx_search", &json!({ "queries": [""], "source": "s<n>" })),
        call.tool("ctx_resume") + "({\"seq\":<n>})"
    )
}

fn more(call: &Call<'_>, words: &[&str], filter: &Filter, last: Cursor) -> String {
    let mut args = Map::new();
    let after = format!("{}.{}", last.at_ms, last.rank);
    args.insert("queries".to_owned(), json!(words));
    args.insert("sort".to_owned(), "timeline".into());
    args.insert("after".to_owned(), after.into());
    if filter.scope != Scope::default() {
        args.insert("scope".to_owned(), filter.scope.as_str().into());
    }
    if let Some(source) = &filter.source {
        args.insert("source".to_owned(), source.as_str().into());
    }
    call.next("ctx_search", &Value::Object(args))
}

/// Handles of the sources and journal rows that fit any of the queries.
fn matching(call: &Call<'_>, store: &dyn Store, words: &[&str], filter: &Filter) -> Result<BTreeSet<String>> {
    let kinds: &[EventKind] = match filter.source.as_deref() {
        None => &[
            EventKind::Prompt,
            EventKind::Edit,
            EventKind::Command,
            EventKind::ToolError,
            EventKind::Index,
            EventKind::Decision,
        ],
        Some("decision") => &[EventKind::Decision],
        Some("prompt") => &[EventKind::Prompt],
        Some(_) => &[],
    };
    let mut found = BTreeSet::new();
    for query in words {
        let mut offset = 0;
        while offset < MATCHES {
            let page = store.search(call.ctx, query, filter, offset as u64, ROWS)?;
            offset += page.hits.len();
            found.extend(page.hits.iter().filter_map(|h| Some(h.source?.to_string())));
            if !page.more || page.hits.is_empty() {
                break;
            }
        }
        if !kinds.is_empty() {
            let rows = store.search_events(call.ctx, query, filter.scope, kinds, MATCHES)?;
            found.extend(rows.iter().map(|e| format!("#{}", e.seq)));
        }
    }
    Ok(found)
}

fn memory_rows(call: &Call<'_>, words: &[&str]) -> Vec<TimelineRow> {
    let adapter = &call.services.adapter;
    let Some(env) = call.env else {
        return Vec::new();
    };
    let mut files = adapter.memory_files(env, &call.ctx.project.worktree);
    files.sort();
    files.dedup();
    let rows = files.iter().zip(MEMORY_RANK..);
    let mut rows: Vec<_> = rows
        .filter_map(|(path, rank)| memory_row(call, path, rank, words))
        .collect();
    rows.sort_by_key(|r| r.cursor);
    rows
}

/// `None` for a file that cannot be read, must not be read or does not match. A file of the project may be a link that a
/// repository brings, so it has to lead to a file of the project. The user's own directories are trusted.
fn memory_row(call: &Call<'_>, path: &Path, rank: i64, words: &[&str]) -> Option<TimelineRow> {
    let project = &call.ctx.project;
    // A rule may name the link or the file behind it.
    allow(call, &read_call(call, path)).ok()?;
    let real = path.canonicalize().ok()?;
    allow(call, &read_call(call, &real)).ok()?;
    let path = &if path.starts_with(&project.worktree) {
        project.contain(path).ok()?
    } else {
        path.to_path_buf()
    };
    let file = open_regular(&real).ok()?;
    let at = file
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let mut bytes = Vec::new();
    file.take(MEMORY_MAX).read_to_end(&mut bytes).ok()?;
    let text = call.redact(&String::from_utf8_lossy(&bytes));
    let words: Vec<String> = words
        .iter()
        .flat_map(|q| q.split_whitespace())
        .map(str::to_lowercase)
        .collect();
    // The line that answers the query says more than the first one.
    let shown = text.lines().find(|line| {
        let line = line.to_lowercase();
        if words.is_empty() {
            !line.trim().is_empty()
        } else {
            words.iter().any(|w| line.contains(w))
        }
    });
    (shown.is_some() || words.is_empty()).then(|| TimelineRow {
        cursor: Cursor {
            at_ms: i64::try_from(at.as_millis()).unwrap_or(i64::MAX),
            rank,
        },
        label: "memory".to_owned(),
        handle: path.display().to_string(),
        first_line: shown.unwrap_or_default().to_owned(),
    })
}
