//! Cutting a text into index chunks (IX-2, IX-3).
//!
//! Pieces cover the whole text without gaps and in order, and none is larger than `CHUNK_MAX`. The same text and
//! format always give the same pieces, so an interrupted indexing run can compute them again and go on.

mod json;
mod lines;
mod markdown;

use cm_core::consts::CHUNK_MAX;
use cm_core::store::Format;
use cm_core::text::prefix;

/// Chunks of plain text and code, and groups of small JSON values, aim for this size. Smaller chunks rank better and
/// leave room for several in one reply.
const TARGET: usize = 2_048;
const TITLE_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub start: usize,
    pub len: usize,
    /// Heading path, JSON path or declaration. `None` for plain text: its first line is part of the body anyway.
    pub title: Option<String>,
}

impl Piece {
    pub fn end(&self) -> usize {
        self.start + self.len
    }
}

pub fn chunk(text: &str, format: Format) -> Vec<Piece> {
    let mut out = Pieces {
        text,
        done: 0,
        list: Vec::new(),
    };
    match format {
        Format::Markdown => markdown::chunk(&mut out),
        Format::Json => {
            if !json::chunk(&mut out) {
                lines::text(&mut out);
            }
        }
        Format::Text => lines::text(&mut out),
        Format::Code => lines::code(&mut out),
    }
    out.list
}

/// The first line with a visible character, without surrounding space.
pub fn first_text_line(text: &str) -> &str {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    prefix(line.unwrap_or_default(), TITLE_MAX)
}

/// Collects pieces and keeps the cover exact.
struct Pieces<'a> {
    text: &'a str,
    done: usize,
    list: Vec<Piece>,
}

impl<'a> Pieces<'a> {
    fn slice(&self, start: usize, end: usize) -> &'a str {
        self.text.get(start..end).unwrap_or_default()
    }

    /// Close a piece at `end`. A piece that is too large is cut at line, word or code-point borders.
    fn close(&mut self, end: usize, title: Option<&str>) {
        while end.saturating_sub(self.done) > CHUNK_MAX {
            let window = prefix(self.slice(self.done, end), CHUNK_MAX);
            let cut = match window.rfind('\n').or_else(|| window.rfind(' ')) {
                Some(at) if at >= CHUNK_MAX / 4 => at + 1,
                _ => window.len(),
            };
            self.push(self.done + cut, title);
        }
        self.push(end, title);
    }

    fn push(&mut self, end: usize, title: Option<&str>) {
        if end > self.done {
            self.list.push(Piece {
                start: self.done,
                len: end - self.done,
                title: title.map(|t| prefix(t, TITLE_MAX).to_owned()),
            });
            self.done = end;
        }
    }
}

#[cfg(test)]
#[allow(clippy::string_slice, clippy::format_collect)]
mod tests {
    use super::*;

    fn cover(text: &str, format: Format) -> Vec<(String, String)> {
        let pieces = chunk(text, format);
        let mut at = 0;
        for p in &pieces {
            assert_eq!(p.start, at);
            assert!(p.len > 0 && p.len <= CHUNK_MAX, "{p:?}");
            at = p.end();
        }
        assert_eq!(at, text.len());
        pieces
            .into_iter()
            .map(|p| {
                (
                    p.title.clone().unwrap_or_default(),
                    text[p.start..p.end()].to_owned(),
                )
            })
            .collect()
    }

    fn titles(text: &str, format: Format) -> Vec<String> {
        cover(text, format).into_iter().map(|(t, _)| t).collect()
    }

    #[test]
    fn ix2_markdown_titles_are_heading_paths() {
        let md = "intro\n\n# Guide\n\n## Install ##\n\nRun it.\n\n### Linux\nUse the package.\n\n## Use\nGo.\n\nOther\n=====\nend\n";
        let t = titles(md, Format::Markdown);
        assert_eq!(
            t,
            [
                "",
                "Guide > Install",
                "Guide > Install > Linux",
                "Guide > Use",
                "Other"
            ]
        );
        assert_eq!(
            cover(md, Format::Markdown)[1].1,
            "# Guide\n\n## Install ##\n\nRun it.\n\n"
        );
    }

    #[test]
    fn ix2_headings_inside_fences_and_front_matter_are_text() {
        let md = "---\ntitle: x\n---\n# A\n````md\n```sh\n# not a heading\n```\n# also not\n````\n~~~\n# no\n```\n~~~\n# B\nb\n";
        assert_eq!(titles(md, Format::Markdown), ["", "A", "B"]);
    }

    #[test]
    fn ix2_fences_and_tables_stay_whole() {
        let filler = "words and more words\n\n".repeat(200);
        let fence = format!(
            "````\n```\n{}\n```\n\n{}````\n",
            "x = 1\n\n".repeat(150),
            "y\n\n".repeat(300)
        );
        let table = format!("| a | b |\n|---|:-:|\n{}", "| 1 | 2 |\n".repeat(300));
        let empty_table = "| lone | header |\n| --- | --- |\n";
        for block in [fence.as_str(), table.as_str(), empty_table] {
            for shift in (0..4_200).step_by(22) {
                let md = format!("# T\n{}{block}\n{filler}", &filler[..shift - shift % 22]);
                let whole = cover(&md, Format::Markdown)
                    .iter()
                    .any(|(_, text)| text.contains(block));
                assert!(whole, "block of {} B after {shift} B was split", block.len());
            }
        }
    }

    #[test]
    fn ix2_a_block_larger_than_a_chunk_is_cut_at_lines() {
        let md = format!("# Big\n```\n{}```\nafter\n", "some code here\n".repeat(1_000));
        let chunks = cover(&md, Format::Markdown);
        assert!(chunks.len() > 3);
        assert!(chunks.iter().all(|(t, c)| t == "Big" && c.ends_with('\n')));
    }

    #[test]
    fn ix3_json_titles_are_paths() {
        let long = "v".repeat(3_000);
        let items: Vec<String> = (0..200)
            .map(|i| format!("{{\"id\": {i}, \"name\": \"item {i}\"}}"))
            .collect();
        let json = format!(
            "{{\n \"name\": \"x\", \"deps\": {{\"serde\": \"{long}\", \"odd key\": \"{long}\"}},\n \"items\": [{}], \"n\": null}}\n",
            items.join(", ")
        );
        let t = titles(&json, Format::Json);
        assert_eq!(t[0], "$.name");
        assert_eq!(t[1], "$.deps.serde");
        assert_eq!(t[2], "$.deps[\"odd key\"]");
        assert!(t[3].starts_with("$.items[0-"), "{t:?}");
        assert_eq!(t.last().unwrap(), "$.n");
        assert_eq!(titles("{\"a\": 1, \"b\": [1, 2]}", Format::Json), ["$.{a, b}"]);
    }

    #[test]
    fn ix3_json_lines_and_broken_json_are_covered() {
        let lines: String = (0..300).map(|i| format!("{{\"id\":{i}}}\n")).collect();
        let t = titles(&lines, Format::Json);
        assert!(t[0].starts_with("$[0-"), "{t:?}");
        for broken in [
            "{\"a\": ",
            "{]",
            "nope",
            "",
            "[1,",
            "\"open",
            "{\"a\" 1}",
            "[1 2]",
        ] {
            cover(broken, Format::Json);
        }
        let deep = "[".repeat(100_000) + &"]".repeat(100_000);
        cover(&deep, Format::Json);
    }

    #[test]
    fn text_without_borders_is_cut_between_code_points() {
        for format in [Format::Text, Format::Code, Format::Markdown, Format::Json] {
            cover(&"é😀".repeat(5_000), format);
            cover(&format!("\"{}\"", "é😀".repeat(5_000)), format);
            cover("", format);
            cover("\n\n\n", format);
            cover("a\r\nb\r\n", format);
        }
    }

    #[test]
    fn code_breaks_between_functions() {
        let body = "    let value = compute(1, 2);\n\n".repeat(20);
        let code: String = (0..12)
            .map(|i| format!("/// Doc {i}.\nfn function_{i}() {{\n{body}}}\n\n"))
            .collect();
        let chunks = cover(&code, Format::Code);
        for (title, text) in &chunks {
            assert!(title.starts_with("fn function_"), "{title}");
            assert!(text.starts_with("/// Doc"), "{text}");
        }
    }
}
