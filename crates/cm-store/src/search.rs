//! Ranked search over chunks and journal rows.

use std::cmp::Reverse;
use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension as _, named_params};

use cm_core::consts::{RRF_K, SNIPPET_MAX};
use cm_core::context::SessionId;
use cm_core::store::{Event, EventKind, Hit, SearchPage, SourceId};
use cm_core::text::{first_line, prefix};

use crate::blob;
use crate::chunk::first_text_line;
use crate::db::Sql;
use crate::journal;
use crate::query::{Finder, Kind, Term, parse};
use crate::schema::{blob_of, start_of};
use crate::scope::{IN_SCOPE, Named, Occurrence, TIER, View, occurrences};
use crate::snippet::snippet;
use crate::words::{Corrector, tokens};

/// Rows with at least this part of the best score are about as relevant as the best one.
const CLOSE: f64 = 0.8;

/// Longest title of a journal row.
const EVENT_TITLE_MAX: usize = 120;

/// A row that matched, with what decides its place.
struct Match {
    /// Chunk id or `seq`.
    id: i64,
    /// BM25 summed over the terms. Higher is better.
    score: f64,
    tier: u8,
    at_ms: i64,
    /// Source id, so that equal rows keep the order in which they were stored.
    order: i64,
    /// Sum of `1 / (k + place)` over the lists that have the row.
    fused: f64,
}

/// Order matches: nearest tier first, then by BM25 alone or fused with recency (SE-2).
///
/// A query of several words also matches rows that have only one common word of it. Such a row gets no credit for
/// being new: recency counts from [`CLOSE`] of the best score of the tier.
fn rank(rows: &mut [Match], fuse: bool, terms: usize) {
    rows.sort_unstable_by(|a, b| a.tier.cmp(&b.tier).then(b.score.total_cmp(&a.score)));
    for tier in rows.chunk_by_mut(|a, b| a.tier == b.tier) {
        add_places(tier, |m| m.score.to_bits());
        if fuse {
            let best = tier.first().map_or(0.0, |m| m.score);
            let floor = if terms > 1 { best * CLOSE } else { 0.0 };
            let strong = tier.partition_point(|m| m.score >= floor);
            if let Some(strong) = tier.get_mut(..strong) {
                strong.sort_unstable_by_key(|m| Reverse(m.at_ms));
                add_places(strong, |m| m.at_ms);
            }
        }
        tier.sort_unstable_by(|a, b| {
            let stored = |m: &Match| (m.order, m.id);
            b.fused
                .total_cmp(&a.fused)
                .then_with(|| stored(a).cmp(&stored(b)))
        });
    }
}

/// Rows with equal keys share a place.
fn add_places<K: PartialEq>(sorted: &mut [Match], key: impl Fn(&Match) -> K) {
    for (group, place) in sorted.chunk_by_mut(|a, b| key(a) == key(b)).zip(RRF_K + 1..) {
        for m in group {
            m.fused += 1.0 / f64::from(place);
        }
    }
}

/// Scores by chunk, in ascending order of the chunk id, as the index returns them.
type Scores = Vec<(i64, f64)>;

/// Merge two lists. `both` gives the score of a chunk that is in both.
fn merge(a: Scores, b: Scores, both: impl Fn(f64, f64) -> f64) -> Scores {
    if a.is_empty() {
        return b;
    }
    let mut out = Scores::with_capacity(a.len() + b.len());
    let mut b = b.into_iter().peekable();
    for (id, score) in a {
        while let Some(other) = b.next_if(|o| o.0 < id) {
            out.push(other);
        }
        let score = b.next_if(|o| o.0 == id).map_or(score, |o| both(score, o.1));
        out.push((id, score));
    }
    out.extend(b);
    out
}

fn sum(a: f64, b: f64) -> f64 {
    a + b
}

/// Looks terms up in the chunks of the sources in view.
struct Lookup<'a> {
    conn: &'a Connection,
    blobs: &'a HashMap<i64, Occurrence>,
    corrected: Vec<(String, String)>,
}

impl Lookup<'_> {
    fn fetch(&self, sql: &str, expression: &str) -> Sql<Scores> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let mut rows = statement.query([expression])?;
        let mut out = Scores::new();
        let mut last = (0, false);
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let blob = blob_of(id);
            if last.0 != blob {
                last = (blob, self.blobs.contains_key(&blob));
            }
            if last.1 {
                // BM25 is negative in SQLite, and better when smaller.
                let score: f64 = row.get(1)?;
                out.push((id, -score));
            }
        }
        Ok(out)
    }

    fn words(&self, term: &Term) -> Sql<Scores> {
        let sql = "SELECT rowid, bm25(words, 5.0, 1.0) FROM words WHERE words MATCH ?1 ORDER BY rowid";
        term.expression()
            .map_or_else(|| Ok(Scores::new()), |e| self.fetch(sql, &e))
    }

    fn trigrams(&self, term: &Term) -> Sql<Scores> {
        let sql = "SELECT rowid, bm25(trigrams) FROM trigrams WHERE trigrams MATCH ?1 ORDER BY rowid";
        term.substring()
            .map_or_else(|| Ok(Scores::new()), |e| self.fetch(sql, &e))
    }

    /// Chunks that have `term`. The terms that were in fact used go to `used`.
    fn term(&mut self, term: &Term, used: &mut Vec<Term>) -> Sql<Scores> {
        let mut found = self.words(term)?;
        // For a name of one or two words, parts of longer words are useful: `user_id` in `superuser_ids`. A longer
        // path that was found as it stands gains nothing, and looking up its trigrams is slow.
        let short = term.kind == Kind::Identifier && tokens(&term.text).count() <= 2;
        if found.is_empty() || short {
            found = merge(found, self.trigrams(term)?, f64::max);
        }
        if !found.is_empty() {
            used.push(term.clone());
            return Ok(found);
        }
        // `getUserNmae` is also a word for the index, so it is corrected whole before it falls apart.
        if let Some((better, hits)) = self.correct(&term.text)? {
            self.corrected.push((term.text.clone(), better.text.clone()));
            used.push(better);
            return Ok(hits);
        }
        for part in term.parts() {
            let hits = match part.kind {
                Kind::Cjk => {
                    used.push(part.clone());
                    self.words(&part)?
                }
                _ => self.term(&part, used)?,
            };
            found = merge(found, hits, sum);
        }
        Ok(found)
    }

    /// The closest whole word that the sources in view have, with its chunks (SE-3). Among equally close words the
    /// one in most chunks, then the first by alphabet.
    fn correct(&self, typed: &str) -> Sql<Option<(Term, Scores)>> {
        let Some(mut corrector) = Corrector::new(typed) else {
            return Ok(None);
        };
        let mut statement = self.conn.prepare_cached(
            "SELECT word FROM vocabulary WHERE chars BETWEEN ?1 AND ?2 ORDER BY chars, word",
        )?;
        let mut rows = statement.query(corrector.lengths().map(blob::to_i64))?;
        while let Some(row) = rows.next()? {
            corrector.offer(row.get_ref(0)?.as_str().unwrap_or_default());
        }
        for group in corrector.groups() {
            let mut best: Option<(Term, Scores)> = None;
            for term in group.iter().filter_map(|word| Term::new(word)) {
                let hits = self.words(&term)?;
                if hits.len() > best.as_ref().map_or(0, |(_, hits)| hits.len()) {
                    best = Some((term, hits));
                }
            }
            if best.is_some() {
                return Ok(best);
            }
        }
        Ok(None)
    }
}

/// Search the chunks of the sources that `named` selects. Everything in view is indexed already.
pub fn chunks(
    conn: &Connection,
    view: &View<'_>,
    named: &Named,
    query: &str,
    offset: u64,
    limit: usize,
) -> Sql<SearchPage> {
    let (blobs, searched) = occurrences(conn, view, named)?;
    let terms = parse(query);
    let mut lookup = Lookup {
        conn,
        blobs: &blobs,
        corrected: Vec::new(),
    };
    let mut scores = Scores::new();
    let mut used = Vec::new();
    if !blobs.is_empty() {
        for term in &terms {
            let hits = lookup.term(term, &mut used)?;
            scores = merge(scores, hits, sum);
        }
    }
    let corrected = lookup.corrected;
    let rows = scores.into_iter().filter_map(|(id, score)| {
        let seen = blobs.get(&blob_of(id))?;
        Some(Match {
            id,
            score,
            tier: seen.tier,
            at_ms: seen.at_ms,
            order: seen.source,
            fused: 0.0,
        })
    });
    let mut rows: Vec<Match> = rows.collect();
    rank(&mut rows, view.scope > 0, terms.len());
    let (page, more) = cut(&rows, offset, limit);
    let finder = Finder::new(&used);
    let mut hits = Vec::with_capacity(page.len());
    for m in page {
        hits.push(hit(conn, m, &finder)?);
    }
    Ok(SearchPage {
        hits,
        more,
        searched,
        corrected,
    })
}

fn cut(rows: &[Match], offset: u64, limit: usize) -> (&[Match], bool) {
    let skip = usize::try_from(offset).unwrap_or(usize::MAX);
    let rest = rows.get(skip..).unwrap_or_default();
    (rest.get(..limit).unwrap_or(rest), rest.len() > limit)
}

fn hit(conn: &Connection, m: &Match, finder: &Finder) -> Sql<Hit> {
    let (len, title): (i64, Option<String>) = conn
        .prepare_cached("SELECT len, title FROM chunks WHERE id = ?1")?
        .query_row([m.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (label, session) = conn
        .prepare_cached("SELECT label, session FROM sources WHERE id = ?1")?
        .query_row([m.order], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
    let offset = start_of(m.id);
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let body = blob::range(conn, blob_of(m.id), start, blob::to_usize(len))?;
    let body = String::from_utf8_lossy(&body);
    Ok(Hit {
        chunk: m.id,
        source: Some(SourceId(m.order)),
        label,
        title: title.unwrap_or_else(|| first_text_line(&body).to_owned()),
        snippet: snippet(&body, finder, SNIPPET_MAX).to_owned(),
        session: SessionId(session),
        at_ms: m.at_ms,
        offset,
    })
}

/// Ranked journal rows of the given kinds. No kinds means all that are ever shown.
pub struct Found {
    pub rows: Vec<i64>,
    pub more: bool,
    pub terms: Vec<Term>,
}

pub fn events(
    conn: &Connection,
    view: &View<'_>,
    query: &str,
    kinds: &[EventKind],
    offset: u64,
    limit: usize,
) -> Sql<Found> {
    let sql = format!(
        "SELECT e.seq, bm25(event_words), e.at_ms, {TIER} AS tier
         FROM event_words JOIN events e ON e.seq = event_words.rowid
         WHERE event_words MATCH :query AND {IN_SCOPE} AND {}",
        journal::KINDS
    );
    let kinds = journal::kind_list(kinds);
    let mut found: HashMap<i64, Match> = HashMap::new();
    let terms = parse(query);
    for term in &terms {
        let mut expressions: Vec<String> = term.expression().into_iter().collect();
        // Without spaces a whole sentence is one term, and it rarely occurs as such.
        expressions.extend(
            term.parts()
                .iter()
                .filter(|p| p.kind == Kind::Cjk)
                .filter_map(Term::expression),
        );
        for expression in expressions {
            let mut statement = conn.prepare_cached(&sql)?;
            let mut rows = statement.query(named_params! {
                ":query": expression, ":kinds": kinds, ":session": view.session,
                ":worktree": view.worktree, ":scope": view.scope,
            })?;
            while let Some(r) = rows.next()? {
                let id = r.get(0)?;
                let score: f64 = r.get(1)?;
                let row = found.entry(id).or_insert(Match {
                    id,
                    score: 0.0,
                    at_ms: r.get(2)?,
                    tier: r.get(3)?,
                    order: id,
                    fused: 0.0,
                });
                row.score -= score;
            }
        }
    }
    let mut rows: Vec<Match> = found.into_values().collect();
    rank(&mut rows, view.scope > 0, terms.len());
    let (page, more) = cut(&rows, offset, limit);
    Ok(Found {
        rows: page.iter().map(|m| m.id).collect(),
        more,
        terms,
    })
}

/// `source: "decision"` and `source: "prompt"` (SE-9).
pub fn event_page(
    conn: &Connection,
    view: &View<'_>,
    kind: EventKind,
    query: &str,
    offset: u64,
    limit: usize,
) -> Sql<SearchPage> {
    let found = events(conn, view, query, &[kind], offset, limit)?;
    let finder = Finder::new(&found.terms);
    let mut hits = Vec::with_capacity(found.rows.len());
    for seq in found.rows {
        if let Some(e) = journal::event(conn, seq)? {
            hits.push(event_hit(e, &finder));
        }
    }
    let searched: i64 = conn
        .prepare_cached(&format!(
            "SELECT count(*) FROM events WHERE kind = :kind AND {IN_SCOPE}"
        ))?
        .query_row(
            named_params! {
                ":kind": kind.as_str(), ":session": view.session, ":worktree": view.worktree,
                ":scope": view.scope,
            },
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    Ok(SearchPage {
        hits,
        more: found.more,
        searched: blob::to_u64(searched),
        corrected: Vec::new(),
    })
}

fn event_hit(e: Event, finder: &Finder) -> Hit {
    Hit {
        // Chunk ids are positive, so the two never meet.
        chunk: -e.seq,
        source: None,
        label: e.kind.as_str().to_owned(),
        title: prefix(first_line(&e.key), EVENT_TITLE_MAX).to_owned(),
        snippet: snippet(&e.body, finder, SNIPPET_MAX).to_owned(),
        session: e.session,
        at_ms: e.at_ms,
        offset: 0,
    }
}

/// Blobs in view that wait for indexing.
pub fn waiting(conn: &Connection, view: &View<'_>, named: &Named) -> Sql<Vec<i64>> {
    let any: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM blobs WHERE ready = 0)")?
        .query_row([], |r| r.get(0))?;
    if !any {
        return Ok(Vec::new());
    }
    let mut out = named.select(
        conn,
        view,
        "DISTINCT blob",
        "AND blob IN (SELECT id FROM blobs WHERE ready = 0)",
        &[],
        |r| r.get(0),
    )?;
    out.sort_unstable();
    out.dedup();
    Ok(out)
}
