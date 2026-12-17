//! Plain text and code: groups of lines.

use cm_core::consts::CHUNK_MAX;

use super::{Pieces, TARGET, first_text_line};

/// How good a place before a line is for a cut. Higher is better.
type Quality = u8;

/// Smallest chunk that a good border may end.
const SMALL: usize = TARGET / 4;

pub fn text(out: &mut Pieces<'_>) {
    group(out, |line, before| {
        u8::from(before.trim().is_empty() && !line.trim().is_empty())
    });
}

pub fn code(out: &mut Pieces<'_>) {
    group(out, |line, before| {
        let starts_block = line.starts_with(|c: char| !c.is_whitespace() && !")]}".contains(c));
        let after_blank = before.trim().is_empty() && !line.trim().is_empty();
        match (starts_block, after_blank) {
            (true, true) => 3,
            (true, false) => 2,
            (false, true) => 1,
            (false, false) => 0,
        }
    });
    let text = out.text;
    for piece in &mut out.list {
        let body = text.get(piece.start..piece.end()).unwrap_or_default();
        piece.title = Some(declaration(body).to_owned());
    }
}

/// The first line that is not a comment or an attribute.
fn declaration(body: &str) -> &str {
    let comment = |l: &str| {
        ["//", "/*", "*", "#", "@", "--", "\"\"\""]
            .iter()
            .any(|c| l.starts_with(c))
    };
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !comment(l) && l.contains(char::is_alphanumeric));
    first_text_line(line.unwrap_or(body))
}

/// Fill chunks up to the target size and end each at the best border on the way.
fn group(out: &mut Pieces<'_>, quality: impl Fn(&str, &str) -> Quality) {
    // Best border since the last cut: quality and offset.
    let mut best: Option<(Quality, usize)> = None;
    let mut at = 0;
    let mut before = "";
    for line in out.text.split_inclusive('\n') {
        let q = quality(line, before);
        if at - out.done >= SMALL && best.is_none_or(|(found, _)| q >= found) {
            best = Some((q, at));
        }
        let end = at + line.len();
        // A line that does not fit the target still joins when there is no border to cut at.
        while end - out.done > TARGET {
            let Some((_, cut)) = best.take() else { break };
            out.close(cut, None);
            if at - out.done >= SMALL {
                best = Some((q, at));
            }
        }
        if end - out.done > CHUNK_MAX {
            out.close(end, None);
            best = None;
        }
        at = end;
        before = line;
    }
    out.close(at, None);
}
