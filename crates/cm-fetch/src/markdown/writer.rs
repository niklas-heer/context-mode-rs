//! Writes blocks of Markdown: collapses white space, indents lists and quotes, and puts blank lines between blocks.

use std::fmt::Write as _;

use cm_core::text::prefix;

/// Deeper lists and quotes are not indented further, so the output stays linear in the input.
const NESTING_MAX: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    Line,
    Blank,
}

enum Container {
    Item { marker: String, used: bool },
    Quote,
}

struct Link {
    start: usize,
    href: String,
    /// Only the first block inside a link becomes the link.
    used: bool,
    /// Opened inside inline code, where only its text is kept.
    in_code: bool,
}

pub struct Pre {
    pub text: String,
    pub language: Option<String>,
}

#[derive(Default)]
pub struct Writer {
    out: String,
    /// Text of the current block.
    line: String,
    space: bool,
    gap: Option<Gap>,
    containers: Vec<Container>,
    /// Containers that were opened beyond `NESTING_MAX`.
    uncounted: usize,
    link: Option<Link>,
    code: Option<usize>,
    heading: Option<usize>,
    pub pre: Option<Pre>,
    /// Holds something that a table cell cannot show.
    pub complex: bool,
}

impl Writer {
    pub fn finish(mut self) -> String {
        self.end_pre();
        self.flush();
        self.out
    }

    pub fn text(&mut self, text: &str) {
        if let Some(pre) = &mut self.pre {
            pre.text.push_str(text);
            return;
        }
        for c in text.chars() {
            match c {
                // Soft hyphen, zero width space, word joiner and byte order mark only disturb a search.
                '\u{ad}' | '\u{200b}' | '\u{2060}' | '\u{feff}' => {}
                c if c.is_whitespace() => self.space = true,
                c => {
                    self.spend_space();
                    self.line.push(c);
                }
            }
        }
    }

    fn spend_space(&mut self) {
        if self.space && !self.line.is_empty() && !self.line.ends_with('\n') {
            self.line.push(' ');
        }
        self.space = false;
    }

    pub fn line_break(&mut self) {
        if let Some(pre) = &mut self.pre {
            pre.text.push('\n');
        } else if self.heading.is_some() {
            self.space = true;
        } else if !self.line.is_empty() {
            self.line.push('\n');
            self.space = false;
        }
    }

    /// The border of a block. Inside a heading it is only a space.
    pub fn boundary(&mut self, gap: Gap) {
        if let Some(pre) = &mut self.pre {
            if !pre.text.is_empty() && !pre.text.ends_with('\n') {
                pre.text.push('\n');
            }
        } else if self.heading.is_some() {
            self.space = true;
        } else {
            self.flush();
            self.request(gap);
        }
    }

    fn request(&mut self, gap: Gap) {
        let at_marker = matches!(self.containers.last(), Some(Container::Item { used: false, .. }));
        if !at_marker {
            self.gap = self.gap.max(Some(gap));
        }
    }

    /// Puts the next block directly below, also when a blank line was asked for.
    pub fn tighten(&mut self) {
        self.gap = Some(Gap::Line);
    }

    pub fn in_item(&self) -> bool {
        self.containers
            .iter()
            .any(|c| matches!(c, Container::Item { .. }))
    }

    pub fn open_item(&mut self, marker: String) {
        self.open_container(Container::Item { marker, used: false });
    }

    pub fn open_quote(&mut self) {
        self.open_container(Container::Quote);
    }

    fn open_container(&mut self, container: Container) {
        if self.containers.len() < NESTING_MAX {
            self.containers.push(container);
        } else {
            self.uncounted += 1;
        }
    }

    /// Returns whether the container has content.
    pub fn close_container(&mut self) -> bool {
        self.flush();
        if self.uncounted > 0 {
            self.uncounted -= 1;
            return true;
        }
        !matches!(self.containers.pop(), Some(Container::Item { used: false, .. }))
    }

    pub fn start_heading(&mut self, level: usize) {
        self.boundary(Gap::Blank);
        self.heading = Some(level);
    }

    /// Returns whether the heading has text.
    pub fn end_heading(&mut self) -> bool {
        let before = self.out.len();
        self.flush();
        self.heading = None;
        self.request(Gap::Blank);
        self.out.len() > before
    }

    pub fn in_heading(&self) -> bool {
        self.heading.is_some()
    }

    pub fn start_link(&mut self, href: String) {
        self.end_link();
        if self.pre.is_none() {
            self.spend_space();
            self.link = Some(Link {
                start: self.line.len(),
                href,
                used: false,
                in_code: self.code.is_some(),
            });
        }
    }

    pub fn end_link(&mut self) {
        self.wrap_link();
        self.link = None;
    }

    fn wrap_link(&mut self) {
        if self.link.as_ref().is_some_and(|link| !link.in_code) {
            self.end_code();
        }
        let Some(link) = &mut self.link else { return };
        let text = split(&mut self.line, link.start);
        let shown = text.trim();
        // A link around nothing but a sign, such as the `¶` after a heading, says nothing.
        let decoration = link.href.is_empty() || link.href.starts_with('#');
        if decoration && !shown.chars().any(char::is_alphanumeric) && shown.chars().count() <= 2 {
            return;
        }
        if shown.is_empty() || decoration || link.used || link.in_code || shown == link.href {
            self.line.push_str(&text);
            return;
        }
        link.used = true;
        let shown = shown.replace('\n', " ");
        let _ = if link.href.contains([' ', '(', ')', '<', '>']) {
            let href = link.href.replace('<', "%3C").replace('>', "%3E");
            write!(self.line, "[{shown}](<{href}>)")
        } else {
            write!(self.line, "[{shown}]({})", link.href)
        };
    }

    pub fn start_code(&mut self) {
        if self.pre.is_none() && self.code.is_none() {
            self.spend_space();
            self.code = Some(self.line.len());
        }
    }

    pub fn end_code(&mut self) {
        if self.link.as_ref().is_some_and(|link| link.in_code) {
            self.end_link();
        }
        let Some(start) = self.code.take() else { return };
        let code = split(&mut self.line, start);
        let code = code.trim();
        if code.is_empty() {
            return;
        }
        let ticks = "`".repeat(longest_run(code, '`') + 1);
        let pad = if code.starts_with('`') || code.ends_with('`') {
            " "
        } else {
            ""
        };
        let _ = write!(self.line, "{ticks}{pad}{code}{pad}{ticks}");
    }

    pub fn start_pre(&mut self, language: Option<String>) {
        self.boundary(Gap::Blank);
        self.pre = Some(Pre {
            text: String::new(),
            language,
        });
    }

    pub fn end_pre(&mut self) {
        let Some(pre) = self.pre.take() else { return };
        let text = pre.text.strip_prefix('\n').unwrap_or(&pre.text).trim_end();
        if !text.is_empty() {
            let fence = "`".repeat(longest_run(text, '`').max(2) + 1);
            let language = pre.language.as_deref().unwrap_or_default();
            self.block(&format!("{fence}{language}\n{text}\n{fence}"));
        }
        self.request(Gap::Blank);
    }

    /// Ends the current paragraph or heading line.
    pub fn flush(&mut self) {
        self.wrap_link();
        self.end_code();
        if let Some(link) = &mut self.link {
            link.start = 0;
        }
        self.space = false;
        let line = std::mem::take(&mut self.line);
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if let Some(level) = self.heading {
            let title = line.replace('\n', " ");
            self.block(&format!("{} {title}", "#".repeat(level)));
        } else {
            let mut text = String::with_capacity(line.len());
            for (i, one) in line.lines().enumerate() {
                if i > 0 {
                    text.push('\n');
                }
                // Page text must not turn into a heading or open a code block.
                if one.starts_with('#') || one.starts_with("```") || one.starts_with("~~~") {
                    text.push('\\');
                }
                text.push_str(one.trim_end());
            }
            self.block(&text);
        }
    }

    /// Writes finished Markdown as one block, with the markers of the open lists and quotes.
    pub fn block(&mut self, text: &str) {
        if !self.out.is_empty() {
            self.out.push('\n');
            if self.gap == Some(Gap::Blank) {
                self.indent();
                self.out.truncate(self.out.trim_end_matches(' ').len());
                self.out.push('\n');
            }
        }
        self.gap = Some(Gap::Line);
        for (i, line) in text.lines().enumerate() {
            if i > 0 {
                self.out.push('\n');
                self.indent();
            } else {
                self.mark();
            }
            self.out.push_str(line);
            if line.is_empty() {
                self.out.truncate(self.out.trim_end_matches(' ').len());
            }
        }
    }

    /// Prefix of a first line. An item writes its marker once.
    fn mark(&mut self) {
        for container in &mut self.containers {
            match container {
                Container::Item { marker, used: false } => self.out.push_str(marker),
                Container::Item { marker, .. } => self.out.extend(marker.chars().map(|_| ' ')),
                Container::Quote => self.out.push_str("> "),
            }
            if let Container::Item { used, .. } = container {
                *used = true;
            }
        }
    }

    /// Prefix of a following or blank line.
    fn indent(&mut self) {
        for container in &self.containers {
            match container {
                // An item that has not started yet belongs to the next block.
                Container::Item { used: false, .. } => break,
                Container::Item { marker, .. } => self.out.extend(marker.chars().map(|_| ' ')),
                Container::Quote => self.out.push_str("> "),
            }
        }
    }
}

/// Cuts `line` at `at` and returns the rest.
fn split(line: &mut String, at: usize) -> String {
    let at = prefix(line, at).len();
    line.split_off(at)
}

fn longest_run(text: &str, sign: char) -> usize {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == sign { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}
