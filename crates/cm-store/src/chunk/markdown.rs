//! Markdown: one chunk per section, or several when the section is large. Fences and tables stay whole.

use cm_core::consts::CHUNK_MAX;

use super::Pieces;

struct Line<'a> {
    start: usize,
    text: &'a str,
}

impl Line<'_> {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }
}

#[derive(Default)]
struct Section {
    /// Titles by level. A missing level is `None`.
    path: [Option<String>; 6],
    /// Whether the open section has more than headings and blank lines.
    body: bool,
}

impl Section {
    fn title(&self) -> Option<String> {
        let parts: Vec<&str> = self.path.iter().flatten().map(String::as_str).collect();
        (!parts.is_empty()).then(|| parts.join(" > "))
    }

    fn enter(&mut self, level: usize, title: &str) {
        for (i, slot) in self.path.iter_mut().enumerate().skip(level - 1) {
            *slot = (i == level - 1 && !title.is_empty()).then(|| title.to_owned());
        }
    }
}

pub fn chunk(out: &mut Pieces<'_>) {
    let mut at = 0;
    let lines: Vec<Line<'_>> = out
        .text
        .split_inclusive('\n')
        .map(|text| {
            let line = Line { start: at, text };
            at += text.len();
            line
        })
        .collect();
    let mut section = Section::default();
    let mut i = front_matter(&lines);
    if let Some(last) = i.checked_sub(1).and_then(|n| lines.get(n)) {
        section.body = true;
        add_block(out, 0, last.end(), &section);
    }
    while let Some(line) = lines.get(i) {
        let next = lines.get(i + 1).map_or("", |l| l.text);
        if let Some((level, title, used)) = heading(line.text, next) {
            // A heading without text of its own joins the section below it, whose title names both.
            if section.body {
                out.close(line.start, section.title().as_deref());
                section.body = false;
            }
            section.enter(level, title);
            i += used;
            continue;
        }
        let count = block(&lines, i);
        let end = lines.get(i + count - 1).map_or(at, Line::end);
        section.body |= !line.text.trim().is_empty();
        add_block(out, line.start, end, &section);
        i += count;
    }
    out.close(at, section.title().as_deref());
}

/// Cut before a block that does not fit the open chunk any more.
fn add_block(out: &mut Pieces<'_>, start: usize, end: usize, section: &Section) {
    if end - out.done > CHUNK_MAX {
        out.close(start, section.title().as_deref());
        if end - start > CHUNK_MAX {
            out.close(end, section.title().as_deref());
        }
    }
}

/// Number of lines of a leading `---` block.
fn front_matter(lines: &[Line<'_>]) -> usize {
    if lines.first().is_none_or(|l| l.text.trim_end() != "---") {
        return 0;
    }
    let close = lines
        .iter()
        .skip(1)
        .position(|l| matches!(l.text.trim_end(), "---" | "..."));
    close.map_or(0, |n| n + 2)
}

/// Level, title and number of lines of a heading.
fn heading<'a>(line: &'a str, next: &str) -> Option<(usize, &'a str, usize)> {
    let text = strip_indent(line)?.trim();
    let marks = text.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&marks) {
        let rest = text.get(marks..)?;
        if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
            return None;
        }
        let rest = rest.trim();
        let open = rest.trim_end_matches('#');
        let title = if open.is_empty() || open.ends_with([' ', '\t']) {
            open.trim_end()
        } else {
            rest
        };
        return Some((marks, title, 1));
    }
    // Underlined headings. Lists, quotes and table rows above `---` are not headings.
    let plain = !text.is_empty()
        && !text.starts_with(['-', '>', '*', '+', '|', '`', '~', '='])
        && !text.contains('|');
    let under = strip_indent(next)?.trim();
    let all = |c: char| !under.is_empty() && under.chars().all(|u| u == c);
    match () {
        () if !plain => None,
        () if all('=') => Some((1, text, 2)),
        () if all('-') && under.len() > 1 => Some((2, text, 2)),
        () => None,
    }
}

/// `None` for an indented code line.
fn strip_indent(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    (line.len() - rest.len() <= 3 && !rest.starts_with('\t')).then_some(rest)
}

/// Number of lines of the block that starts at `i`, with the blank lines after it. At least one.
fn block(lines: &[Line<'_>], i: usize) -> usize {
    let rest = lines.get(i..).unwrap_or_default();
    let is_blank = |l: &Line<'_>| l.text.trim().is_empty();
    if rest.first().is_some_and(is_blank) {
        return rest.iter().take_while(|l| is_blank(l)).count();
    }
    let body = fence(rest).or_else(|| table(rest)).unwrap_or_else(|| {
        let more = rest.iter().enumerate().skip(1).take_while(|(n, l)| {
            let tail = rest.get(*n..).unwrap_or_default();
            let next = tail.get(1).map_or("", |l| l.text);
            !is_blank(l) && open_fence(l.text).is_none() && !is_table(tail) && heading(l.text, next).is_none()
        });
        1 + more.count()
    });
    body + rest.iter().skip(body).take_while(|l| is_blank(l)).count()
}

/// The fence character and its count. Fences in lists are indented, so any indentation counts.
fn open_fence(line: &str) -> Option<(char, usize)> {
    let text = line.trim_start();
    let mark = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let count = text.chars().take_while(|c| *c == mark).count();
    let info = text.get(count..).unwrap_or_default();
    (count >= 3 && !(mark == '`' && info.contains('`'))).then_some((mark, count))
}

/// Lines of a fenced block. A fence inside it needs at least as many marks and no info string to end it, and an
/// open fence runs to the end of the text.
fn fence(lines: &[Line<'_>]) -> Option<usize> {
    let (mark, count) = open_fence(lines.first()?.text)?;
    let closes = |l: &Line<'_>| {
        let text = l.text.trim();
        text.len() >= count && text.chars().all(|c| c == mark)
    };
    Some(
        lines
            .iter()
            .skip(1)
            .position(closes)
            .map_or(lines.len(), |n| n + 2),
    )
}

/// A header row and a delimiter row with the same number of cells.
fn is_table(lines: &[Line<'_>]) -> bool {
    let (Some(head), Some(rule)) = (lines.first(), lines.get(1)) else {
        return false;
    };
    let rule = rule.text.trim();
    let dashes = |cell: &str| {
        let inner = cell.trim();
        let inner = inner.strip_prefix(':').unwrap_or(inner);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        !inner.is_empty() && inner.bytes().all(|b| b == b'-')
    };
    head.text.contains('|') && rule.contains('|') && rule.trim_matches('|').split('|').all(dashes)
}

fn table(lines: &[Line<'_>]) -> Option<usize> {
    is_table(lines).then(|| 2 + lines.iter().skip(2).take_while(|l| l.text.contains('|')).count())
}
