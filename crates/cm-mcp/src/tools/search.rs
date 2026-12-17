//! `ctx_search`: ranked passages and the ordered read. The timeline has its own module.

use std::collections::BTreeSet;

use cm_core::consts::{OUTPUT_CAP, SEARCH_HITS, SNIPPET_MAX};
use cm_core::store::{Filter, Hit, Scope, SearchPage, SourceId, Store};
use cm_core::text::prefix;
use cm_core::{Error, Result};
use serde_json::{Map, Value, json};

use super::{Call, LABEL_MAX, timeline};
use crate::ToolReply;
use crate::args::Args;
use crate::catalog::MAX_QUERIES;
use crate::text::{line, push_line};

/// Longest query as JSON. Every query is repeated in its `More:` line, and all of them must fit.
const QUERY_MAX: usize = 600;
/// Room for the header of an ordered read. Fixed, so that page borders do not depend on the label.
const HEADER_ROOM: usize = 1_024;
pub const PAGE: usize = OUTPUT_CAP - HEADER_ROOM;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Relevance,
    Timeline,
}

pub fn run(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let queries = args.list("queries", MAX_QUERIES)?;
    check_queries(&queries)?;
    let scopes = [Scope::Session, Scope::Worktree, Scope::Project].map(|s| (s.as_str(), s));
    let scope = args.choice("scope", &scopes)?;
    if scope == Some(Scope::Session) && !call.ctx.session.is_known() {
        return Err(Error::invalid(
            "the agent did not tell us its session id. Use scope \"worktree\"",
        ));
    }
    let source = args.filled("source")?;
    let offset = args.number("offset")?.unwrap_or(0);
    let after = args.get("after").map(timeline::cursor).transpose()?;
    let sort = args.choice(
        "sort",
        &[("relevance", Sort::Relevance), ("timeline", Sort::Timeline)],
    )?;
    let words: Vec<_> = queries.iter().copied().filter(|q| !q.trim().is_empty()).collect();

    if sort == Some(Sort::Timeline) {
        if offset > 0 {
            return Err(Error::invalid(
                "`offset` does not work with sort \"timeline\". Page with `after`",
            ));
        }
        return timeline::run(call, &words, scope, source, after);
    }
    if after.is_some_and(|a| !timeline::is_start(a)) {
        return Err(Error::invalid(
            "`after` works only with sort \"timeline\". Page hits with `offset`",
        ));
    }
    let store = call.store()?;
    let reserved = source.is_some_and(|s| matches!(s, "decision" | "prompt"));
    if words.is_empty() {
        let Some(source) = source else {
            return Err(Error::invalid(
                "`queries` is empty. Send keywords, or an empty query with `source` to read that source in order",
            ));
        };
        if reserved {
            let next = call.next(
                "ctx_search",
                &json!({ "queries": [], "source": source, "sort": "timeline" }),
            );
            return Err(Error::invalid(format!(
                "`{source}` is many short rows and not one text. List them: {next}"
            )));
        }
        let (id, _) = call.find(store.as_ref(), source, scope)?;
        return ordered(call, store.as_ref(), id, offset, None);
    }
    let (filter, one) = match source {
        Some(source) if !reserved => {
            let (id, mut filter) = call.find(store.as_ref(), source, scope)?;
            if source.len() > LABEL_MAX {
                // The `More:` lines repeat the name. The handle keeps them short.
                filter.source = Some(id.to_string());
            }
            (filter, Some(id))
        }
        _ => {
            let filter = Filter {
                scope: scope.unwrap_or_default(),
                source: source.map(ToOwned::to_owned),
                only: Vec::new(),
            };
            (filter, None)
        }
    };
    ranked(call, store.as_ref(), &words, &filter, one, offset)
}

pub fn check_queries(queries: &[&str]) -> Result<()> {
    if queries
        .iter()
        .any(|q| Value::from(*q).to_string().len() > QUERY_MAX)
    {
        return Err(Error::invalid(format!(
            "a query is longer than {QUERY_MAX} bytes. Send keywords"
        )));
    }
    Ok(())
}

fn ranked(
    call: &Call<'_>,
    store: &dyn Store,
    queries: &[&str],
    filter: &Filter,
    one: Option<SourceId>,
    offset: u64,
) -> Result<ToolReply> {
    let pages = queries
        .iter()
        .map(|q| store.search(call.ctx, q, filter, offset, SEARCH_HITS))
        .collect::<Result<Vec<_>>>()?;
    if pages.iter().all(|p| p.hits.is_empty()) {
        // One named source without a match is most useful as its own text (SE-6).
        if let Some(id) = one.filter(|_| offset == 0) {
            return ordered(call, store, id, 0, Some(&queries.join("\", \"")));
        }
        return Ok(ToolReply::text(nothing(call, queries, filter, &pages, offset)));
    }
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    let hint = pages.iter().flat_map(|p| &p.hits).find_map(|h| {
        let call = call.read_call(h.source?, h.offset);
        Some(format!(
            "To read on from a hit, use its handle and the number after @: {call}"
        ))
    });
    let room = OUTPUT_CAP - hint.as_ref().map_or(0, |h| h.len() + 2);
    for (at, (query, page)) in queries.iter().zip(&pages).enumerate() {
        let share = room.saturating_sub(out.len() + 1) / (queries.len() - at);
        let hits = Hits {
            query,
            page,
            heading: queries.len() > 1,
            none: format!(
                "No match in {} sources (scope {}).",
                page.searched,
                filter.scope.as_str()
            ),
        };
        hits.write(&mut out, &mut seen, share, |shown| {
            next_hits(call, query, filter, offset.saturating_add(shown))
        });
    }
    if let Some(hint) = hint {
        push_line(&mut out, &hint);
    }
    Ok(ToolReply::text(out))
}

/// The same search for one query from another offset. Only values that differ from the default are named.
fn next_hits(call: &Call<'_>, query: &str, filter: &Filter, offset: u64) -> String {
    let mut args = Map::new();
    args.insert("queries".to_owned(), json!([query]));
    if filter.scope != Scope::default() {
        args.insert("scope".to_owned(), filter.scope.as_str().into());
    }
    if let Some(source) = &filter.source {
        args.insert("source".to_owned(), source.as_str().into());
    }
    if offset > 0 {
        args.insert("offset".to_owned(), offset.into());
    }
    call.next("ctx_search", &Value::Object(args))
}

fn nothing(call: &Call<'_>, queries: &[&str], filter: &Filter, pages: &[SearchPage], offset: u64) -> String {
    let searched = pages.iter().map(|p| p.searched).max().unwrap_or(0);
    let scope = filter.scope.as_str();
    if offset > 0 {
        return format!("No more hits after offset {offset} (scope {scope}, {searched} sources searched).");
    }
    let mut out = format!("No match in scope {scope}: {searched} sources searched.");
    if let Some(query) = queries.first().filter(|_| filter.scope != Scope::Project) {
        let wider = Filter {
            scope: Scope::Project,
            ..filter.clone()
        };
        push_line(
            &mut out,
            &format!("Search all worktrees: {}", next_hits(call, query, &wider, 0)),
        );
    }
    out
}

/// The hits of one query.
pub struct Hits<'a> {
    pub query: &'a str,
    pub page: &'a SearchPage,
    /// Name the query first. Needed when a reply answers several.
    pub heading: bool,
    /// What to say without a hit.
    pub none: String,
}

impl Hits<'_> {
    /// Append whole hits while they fit into `budget` bytes. Chunks in `seen` are skipped and new ones added.
    /// `more` makes the call that continues after the given number of hits.
    pub fn write(
        &self,
        out: &mut String,
        seen: &mut BTreeSet<i64>,
        budget: usize,
        more: impl Fn(u64) -> String,
    ) {
        let start = out.len();
        if self.heading {
            push_line(out, &format!("## {}", line(self.query, LABEL_MAX)));
        }
        for (typed, used) in self.page.corrected.iter().take(3) {
            let (typed, used) = (line(typed, 60), line(used, 60));
            push_line(out, &format!("`{typed}` is not indexed. Searched for `{used}`."));
        }
        if self.page.hits.is_empty() {
            return push_line(out, &self.none);
        }
        let total = self.page.hits.len() as u64;
        let end = (start + budget).saturating_sub(more(u64::MAX).len() + "More: \n".len());
        let (mut shown, mut repeated) = (0, 0);
        for hit in &self.page.hits {
            let text = format_hit(hit);
            if seen.contains(&hit.chunk) {
                repeated += 1;
            } else if out.len() + text.len() < end {
                push_line(out, &text);
                seen.insert(hit.chunk);
            } else {
                break;
            }
            shown += 1;
        }
        if repeated > 0 && out.len() + 48 < end {
            push_line(out, &format!("{repeated} more shown above."));
        }
        if self.page.more || shown < total {
            push_line(out, &format!("More: {}", more(shown)));
        }
    }
}

fn format_hit(hit: &Hit) -> String {
    let place = hit.source.map_or_else(
        || format!("#{}", hit.chunk.abs()),
        |s| format!("{s} @{}", hit.offset),
    );
    let label = line(&hit.label, LABEL_MAX);
    let title = line(&hit.title, LABEL_MAX);
    // The title of a text without headings is its first line, which the snippet often starts with.
    let title = if title.is_empty()
        || title == label
        || hit.snippet.trim_start().starts_with(title.trim_end_matches('…'))
    {
        String::new()
    } else {
        format!(" › {title}")
    };
    format!(
        "[{place}] {label}{title}\n{}\n",
        prefix(&hit.snippet, SNIPPET_MAX).trim_end_matches('\n')
    )
}

/// One page of exact text, in its own block after the header (SE-10).
fn ordered(
    call: &Call<'_>,
    store: &dyn Store,
    id: SourceId,
    offset: u64,
    missed: Option<&str>,
) -> Result<ToolReply> {
    let page = store.read(call.ctx, id, offset, PAGE)?;
    let end = page.offset + page.text.len() as u64;
    let mut header = String::new();
    if let Some(missed) = missed {
        push_line(
            &mut header,
            &format!(
                "No match for \"{}\" here, so this is the text from its start.",
                line(missed, LABEL_MAX)
            ),
        );
    }
    push_line(
        &mut header,
        &format!(
            "{id} {} · bytes {} to {end} of {}",
            line(&page.label, LABEL_MAX),
            page.offset,
            page.total
        ),
    );
    if let Some(next) = page.next_offset() {
        push_line(&mut header, &format!("More: {}", call.read_call(id, next)));
    }
    Ok(with_page(&header, page.text))
}

/// A header block, then the exact text. No empty block, because some hosts refuse one.
pub fn with_page(header: &str, text: String) -> ToolReply {
    let mut blocks = vec![header.trim_end().to_owned()];
    if !text.is_empty() {
        blocks.push(text);
    }
    ToolReply {
        blocks,
        ..ToolReply::default()
    }
}
