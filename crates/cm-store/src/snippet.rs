//! The part of a chunk that is shown (SE-4), and the best chunks of a source.

use cm_core::store::Format;
use cm_core::text::prefix;

use crate::chunk::chunk;
use crate::query::{Finder, Term};

/// At most `max` bytes of `text` around the best match: whole lines, with fenced blocks kept whole when they fit.
/// The result is one unbroken part of `text`.
pub fn snippet<'a>(text: &'a str, finder: &Finder, max: usize) -> &'a str {
    if text.len() <= max {
        return text;
    }
    let (at, len) = best_match(text, finder, max);
    let units = units(text, max);
    let home = units.partition_point(|(_, end)| *end <= at);
    let Some(&(mut start, mut end)) = units.get(home) else {
        return prefix(text, max);
    };
    if end - start > max {
        return window(text, start, end, at + len / 2, max);
    }
    // Grow to both sides in turn while whole units fit.
    let (mut above, mut below) = (home, home + 1);
    loop {
        let up = above
            .checked_sub(1)
            .and_then(|i| units.get(i))
            .filter(|u| end - u.0 <= max);
        let down = units.get(below).filter(|u| u.1 - start <= max);
        let upper = at.saturating_sub(start);
        let lower = end.saturating_sub(at);
        match (up, down) {
            (Some(u), None) => {
                start = u.0;
                above -= 1;
            }
            (Some(u), Some(_)) if upper < lower => {
                start = u.0;
                above -= 1;
            }
            (_, Some(d)) => {
                end = d.1;
                below += 1;
            }
            (None, None) => break,
        }
    }
    text.get(start..end).unwrap_or_default().trim_matches('\n')
}

/// Where most different terms are close together. The start of the text when nothing is found, because then the
/// title matched.
fn best_match(text: &str, finder: &Finder, max: usize) -> (usize, usize) {
    let mut found = Vec::new();
    finder.each(text, |f| found.push(f));
    found.sort_by_key(|f| f.at);
    let mut best = (0, (0, 0));
    for (i, f) in found.iter().enumerate() {
        // Two exact words outweigh any number of related forms.
        let mut terms: Vec<(usize, u32)> = Vec::new();
        for other in found
            .iter()
            .skip(i)
            .take_while(|o| o.at - f.at < max / 2)
            .take(64)
        {
            let weight = if other.exact { 4 } else { 1 };
            match terms.iter_mut().find(|(t, _)| *t == other.term) {
                Some((_, w)) => *w = weight.max(*w),
                None => terms.push((other.term, weight)),
            }
        }
        let score: u32 = terms.iter().map(|(_, w)| w).sum();
        if score > best.0 {
            best = (score, (f.at, f.len));
        }
    }
    best.1
}

/// Lines, and fenced blocks of at most `max` bytes as one unit each.
fn units(text: &str, max: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut open: Option<(&str, usize, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let end = at + line.len();
        out.push((at, end));
        let mark = line.trim_start();
        let count = mark
            .bytes()
            .take_while(|b| Some(*b) == mark.bytes().next())
            .count();
        let mark = mark
            .get(..count)
            .filter(|m| count >= 3 && m.starts_with(['`', '~']));
        match (open, mark) {
            (None, Some(mark)) => open = Some((mark, at, out.len() - 1)),
            (Some((first, start, index)), Some(mark)) if mark.starts_with(first) && line.trim() == mark => {
                if end - start <= max {
                    out.truncate(index);
                    out.push((start, end));
                }
                open = None;
            }
            _ => {}
        }
        at = end;
    }
    out
}

/// `max` bytes around `centre` inside one long line, on code-point borders.
fn window(text: &str, start: usize, end: usize, centre: usize, max: usize) -> &str {
    let from = centre
        .saturating_sub(max / 2)
        .min(end.saturating_sub(max))
        .max(start);
    let from = text.ceil_char_boundary(from);
    let to = text.floor_char_boundary((from + max).min(end));
    text.get(from..to).unwrap_or_default()
}

struct Candidate<'a> {
    body: &'a str,
    score: f64,
}

/// Whole chunks that fit the terms best, in reading order, at most `budget` bytes.
///
/// Works on the texts alone, so a hook can call it right after it stored an output that is not indexed yet.
pub fn excerpt(texts: &[(String, Format)], terms: &[Term], budget: usize) -> String {
    let finder = Finder::new(terms);
    let mut counts: Vec<Vec<u32>> = Vec::new();
    let mut chunks: Vec<Candidate<'_>> = Vec::new();
    let mut with_term = vec![0_u32; terms.len()];
    for (text, format) in texts {
        for piece in chunk(text, *format) {
            let body = text.get(piece.start..piece.end()).unwrap_or_default();
            if body.trim().is_empty() {
                continue;
            }
            let mut count = vec![0; terms.len()];
            finder.each(body, |f| add(&mut count, f.term, if f.exact { 2 } else { 1 }));
            finder.each(piece.title.as_deref().unwrap_or_default(), |f| {
                add(&mut count, f.term, 10);
            });
            for (n, c) in with_term.iter_mut().zip(&count) {
                *n += u32::from(*c > 0);
            }
            counts.push(count);
            chunks.push(Candidate { body, score: 0.0 });
        }
    }
    let all = f64::from(u32::try_from(chunks.len()).unwrap_or(u32::MAX));
    for (chunk, count) in chunks.iter_mut().zip(&counts) {
        for (c, n) in count.iter().zip(&with_term) {
            let rarity = (1.0 + all / f64::from(*n).max(1.0)).ln();
            chunk.score += rarity * f64::from(*c) / (f64::from(*c) + 2.0);
        }
    }
    let any = chunks.iter().any(|c| c.score > 0.0);
    let mut order: Vec<usize> = (0..chunks.len()).collect();
    let score = |i: &usize| chunks.get(*i).map_or(0.0, |c| c.score);
    order.sort_by(|a, b| score(b).total_cmp(&score(a)));
    if any {
        order.retain(|i| score(i) > 0.0);
    }
    let Some(first) = order.first().and_then(|i| chunks.get(*i)) else {
        return String::new();
    };
    if first.body.len() > budget {
        return snippet(first.body, &finder, budget).to_owned();
    }
    let mut taken = Vec::new();
    let mut size = 0;
    for i in order {
        // One byte for a line break that a chunk may lack. The first one fits, as checked above.
        let cost = chunks
            .get(i)
            .map_or(0, |c| c.body.len() + usize::from(!c.body.ends_with('\n')));
        if taken.is_empty() || size + cost <= budget {
            size += cost;
            taken.push(i);
        }
    }
    taken.sort_unstable();
    let mut out = String::with_capacity(size);
    for c in taken.into_iter().filter_map(|i| chunks.get(i)) {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(c.body);
    }
    out
}

fn add(counts: &mut [u32], term: usize, n: u32) {
    if let Some(c) = counts.get_mut(term) {
        *c = c.saturating_add(n);
    }
}
