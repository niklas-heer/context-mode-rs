//! HTML to Markdown (IX-4).
//!
//! `html5gum` splits the page into tags and text as the HTML standard says, with character references decoded. This
//! module keeps a stack of open elements and writes Markdown as it goes. There is no document tree and no recursion,
//! so deep nesting costs memory and nothing else.

mod table;
mod tree;
mod writer;

use std::convert::Infallible;

use html5gum::emitters::callback::{CallbackEmitter, CallbackEvent};
use html5gum::{Span, Tokenizer};
use url::Url;

use table::{Cell, Rendered, Table};
use tree::Tree;
use writer::{Gap, Writer};

/// Deeper tables are written as plain blocks. Each level copies the text of its cells once more.
const TABLES_MAX: usize = 4;

/// Text of a page with headings, lists, links, tables and code (IX-4).
///
/// Links stay as they are in the page, unless it names a `<base>`. Use [`html_to_markdown_at`] when the address of
/// the page is known.
pub fn html_to_markdown(html: &str) -> String {
    convert(html, None)
}

/// Like [`html_to_markdown`], with links made absolute.
pub fn html_to_markdown_at(html: &str, url: &str) -> String {
    convert(html, Url::parse(url).ok())
}

fn convert(html: &str, base: Option<Url>) -> String {
    let text = run(html, base.clone(), true);
    if text.is_empty() {
        // A page that keeps everything in its header, or never closes its menu.
        run(html, base, false)
    } else {
        text
    }
}

fn run(html: &str, base: Option<Url>, drop_chrome: bool) -> String {
    let mut page = Page::new(base, drop_chrome);
    let handle = |event: CallbackEvent<'_>, _: Span<()>| -> Option<Infallible> {
        page.event(&event);
        None
    };
    let mut emitter = CallbackEmitter::new(handle);
    emitter.naively_switch_states(true);
    let done = Tokenizer::new_with_emitter(html, emitter).finish();
    debug_assert!(done.is_ok(), "reading from memory cannot fail");
    page.finish()
}

/// The attributes that matter here.
#[derive(Default)]
struct Attributes {
    current: Vec<u8>,
    values: Vec<(Attribute, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attribute {
    Hidden,
    AriaHidden,
    Role,
    Style,
    Class,
    Language,
    Href,
    Alt,
    Start,
    Columns,
    Rows,
}

impl Attributes {
    fn name(&mut self, name: &[u8]) {
        self.current = name.to_vec();
        // `hidden` usually has no value.
        self.value(b"");
    }

    /// The first attribute of a name counts.
    fn value(&mut self, value: &[u8]) {
        let key = match self.current.as_slice() {
            b"hidden" => Attribute::Hidden,
            b"aria-hidden" => Attribute::AriaHidden,
            b"role" => Attribute::Role,
            b"style" => Attribute::Style,
            b"class" => Attribute::Class,
            b"data-lang" | b"data-language" => Attribute::Language,
            b"href" => Attribute::Href,
            b"alt" => Attribute::Alt,
            b"start" => Attribute::Start,
            b"colspan" => Attribute::Columns,
            b"rowspan" => Attribute::Rows,
            _ => return,
        };
        let value = String::from_utf8_lossy(value);
        match self.values.iter_mut().find(|(k, _)| *k == key) {
            Some((_, old)) if old.is_empty() => value.trim().clone_into(old),
            Some(_) => {}
            None => self.values.push((key, value.trim().to_owned())),
        }
    }

    fn get(&self, key: Attribute) -> Option<&str> {
        self.values
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| value.as_str())
    }

    fn number(&self, key: Attribute) -> Option<usize> {
        self.get(key)?.parse().ok()
    }

    fn clear(&mut self) {
        self.current.clear();
        self.values.clear();
    }

    fn is_hidden(&self) -> bool {
        let by_style = || {
            let style: String = self
                .get(Attribute::Style)
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            style
                .split(';')
                .any(|rule| rule.starts_with("display:none") || rule.starts_with("visibility:hidden"))
        };
        self.get(Attribute::Hidden).is_some_and(|v| v != "until-found")
            || self.get(Attribute::AriaHidden) == Some("true")
            || by_style()
    }

    fn is_chrome(&self) -> bool {
        matches!(
            self.get(Attribute::Role),
            Some("navigation" | "banner" | "contentinfo" | "search")
        )
    }

    /// Language of a code block from `data-lang` or the usual class names of highlighters.
    fn language(&self) -> Option<String> {
        const PREFIXES: [&str; 4] = ["language-", "lang-", "highlight-source-", "highlight-"];
        const NOT_A_LANGUAGE: [&str; 6] = ["default", "none", "text", "plaintext", "notranslate", "wrapper"];
        let class = self.get(Attribute::Class).unwrap_or_default();
        let names = class
            .split_whitespace()
            .filter_map(|c| PREFIXES.iter().find_map(|p| c.strip_prefix(p)));
        self.get(Attribute::Language)
            .into_iter()
            .chain(names)
            .map(str::to_ascii_lowercase)
            .find(|name| {
                (1..=32).contains(&name.len())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c))
                    && !NOT_A_LANGUAGE.contains(&name.as_str())
            })
    }
}

/// What closing an element has to undo.
enum Effect {
    None,
    /// Nothing inside is shown.
    Skip,
    Title,
    Block {
        language: Option<String>,
    },
    Paragraph,
    Heading {
        level: usize,
    },
    List,
    Item,
    Quote,
    Pre,
    Code,
    Link,
    Table,
    Cell(Cell),
}

struct List {
    /// The next number of an ordered list.
    next: Option<usize>,
    /// An item was written, so the next one follows without a blank line.
    started: bool,
}

struct Page {
    base: Option<Url>,
    drop_chrome: bool,
    attributes: Attributes,
    name: Vec<u8>,
    tree: Tree<Effect>,
    /// Number of open elements that hide their content.
    skipping: usize,
    /// The page, and one more writer for each open table cell.
    writers: Vec<Writer>,
    current: Writer,
    tables: Vec<Table>,
    lists: Vec<List>,
    heading_at: Option<usize>,
    title: Option<String>,
    has_h1: bool,
}

const HEADINGS: [&[u8]; 6] = [b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];
const LISTS: [&[u8]; 4] = [b"ul", b"ol", b"menu", b"dir"];

impl Page {
    fn new(base: Option<Url>, drop_chrome: bool) -> Self {
        Self {
            base,
            drop_chrome,
            attributes: Attributes::default(),
            name: Vec::new(),
            tree: Tree::new(),
            skipping: 0,
            writers: Vec::new(),
            current: Writer::default(),
            tables: Vec::new(),
            lists: Vec::new(),
            heading_at: None,
            title: None,
            has_h1: false,
        }
    }

    fn finish(mut self) -> String {
        self.close_to(0);
        let text = self.current.finish();
        let title = self.title.unwrap_or_default();
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if self.has_h1 || title.is_empty() {
            text
        } else if text.is_empty() {
            format!("# {title}")
        } else {
            format!("# {title}\n\n{text}")
        }
    }

    fn event(&mut self, event: &CallbackEvent<'_>) {
        match event {
            CallbackEvent::OpenStartTag { name } => {
                self.attributes.clear();
                self.name = name.to_vec();
            }
            CallbackEvent::AttributeName { name } => self.attributes.name(name),
            CallbackEvent::AttributeValue { value } => self.attributes.value(value),
            CallbackEvent::CloseStartTag { self_closing } => {
                let name = std::mem::take(&mut self.name);
                self.start(&name, *self_closing);
            }
            CallbackEvent::EndTag { name } => self.end(name),
            CallbackEvent::String { value } => self.text(&String::from_utf8_lossy(value)),
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.skipping > 0 {
            return;
        }
        if matches!(self.tree.innermost().next(), Some(Effect::Title)) {
            if self.title.is_none() {
                self.title = Some(text.to_owned());
            }
        } else {
            self.current.text(text);
        }
    }

    fn start(&mut self, name: &[u8], self_closing: bool) {
        self.close_implied(name);
        match name {
            b"html" | b"body" | b"head" => return,
            b"br" | b"hr" | b"img" | b"base" | b"wbr" | b"input" | b"meta" | b"link" | b"area" | b"col"
            | b"embed" | b"param" | b"source" | b"track" => {
                if self.skipping == 0 {
                    self.void(name);
                }
                return;
            }
            _ => {}
        }
        if self.skipping > 0 {
            // Only SVG and MathML have self-closing elements, and SVG is always skipped.
            if !self_closing {
                self.tree.push(name, Effect::None);
            }
            return;
        }
        let effect = if self.is_dropped(name) {
            self.skipping += 1;
            Effect::Skip
        } else if self.current.pre.is_some() {
            self.start_in_pre(name)
        } else {
            self.start_shown(name)
        };
        if matches!(effect, Effect::Heading { .. }) {
            self.heading_at = Some(self.tree.len());
        }
        self.tree.push(name, effect);
    }

    /// Closes what the start of `name` closes by the rules of HTML, such as an open `<p>` or `<li>`.
    fn close_implied(&mut self, name: &[u8]) {
        let table = self.tree.innermost_of(&[b"table"]);
        let (siblings, border): (&[&[u8]], _) = match name {
            b"li" => (&[b"li"], self.tree.innermost_of(&LISTS)),
            b"dt" | b"dd" => (&[b"dt", b"dd"], self.tree.innermost_of(&[b"dl"])),
            b"tr" | b"tbody" | b"thead" | b"tfoot" => (&[b"tr", b"td", b"th", b"caption"], table),
            b"td" | b"th" => (&[b"td", b"th", b"caption"], table),
            _ => (&[], None),
        };
        // The outermost of these, so that a new row also closes the open cell.
        let open = siblings
            .iter()
            .filter_map(|s| self.tree.innermost_of(&[s]))
            .filter(|i| Some(*i) > border)
            .min();
        if let Some(index) = open
            && (table < Some(index))
        {
            self.close_to(index);
        }
        if starts_block(name)
            && let Some(index) = self.tree.closed_by(b"p")
        {
            self.close_to(index);
        }
        if self.skipping == 0
            && ends_heading(name)
            && let Some(index) = self.heading_at
        {
            self.close_to(index);
        }
    }

    fn void(&mut self, name: &[u8]) {
        match name {
            b"br" => self.current.line_break(),
            b"hr" if self.current.pre.is_none() => {
                self.current.boundary(Gap::Blank);
                self.current.block("---");
                self.current.boundary(Gap::Blank);
            }
            b"img" if !self.attributes.is_hidden() => {
                let alt = self.attributes.get(Attribute::Alt).unwrap_or_default().to_owned();
                self.current.text(&alt);
            }
            b"base" => {
                if let Some(href) = self.attributes.get(Attribute::Href) {
                    let base = match &self.base {
                        Some(base) => base.join(href),
                        None => Url::parse(href),
                    };
                    self.base = base.ok().or(self.base.take());
                }
            }
            _ => {}
        }
    }

    fn is_dropped(&self, name: &[u8]) -> bool {
        match name {
            b"script" | b"style" | b"template" | b"noscript" | b"svg" | b"iframe" | b"noembed"
            | b"noframes" | b"object" | b"canvas" | b"audio" | b"video" | b"select" | b"datalist"
            | b"textarea" => true,
            // Some pages put the heading of a fold-out section into a button.
            b"button" if !self.current.in_heading() => true,
            _ if self.attributes.is_hidden() => true,
            _ if !self.drop_chrome => false,
            b"nav" => true,
            b"header" | b"footer" => self
                .tree
                .innermost_of(&[b"main", b"article", b"section"])
                .is_none(),
            _ => self.attributes.is_chrome(),
        }
    }

    fn start_in_pre(&mut self, name: &[u8]) -> Effect {
        let language = self.attributes.language();
        if let Some(pre) = &mut self.current.pre
            && pre.language.is_none()
            && name == b"code"
        {
            pre.language = language;
        }
        if starts_block(name) || name == b"tr" {
            self.current.boundary(Gap::Line);
        }
        Effect::None
    }

    fn start_shown(&mut self, name: &[u8]) -> Effect {
        let item_gap = if self.current.in_item() {
            Gap::Line
        } else {
            Gap::Blank
        };
        match name {
            b"title" => Effect::Title,
            b"p" => {
                self.current.boundary(Gap::Blank);
                Effect::Paragraph
            }
            b"a" => {
                let href = self.href();
                self.current.start_link(href);
                Effect::Link
            }
            b"code" | b"kbd" | b"samp" | b"tt" => {
                self.current.start_code();
                Effect::Code
            }
            b"pre" | b"listing" | b"xmp" | b"plaintext" => {
                let around = self.tree.innermost().take(3).find_map(|effect| match effect {
                    Effect::Block { language } => language.clone(),
                    _ => None,
                });
                let language = self.attributes.language().or(around);
                self.current.start_pre(language);
                self.mark_complex();
                Effect::Pre
            }
            b"blockquote" => {
                self.current.boundary(Gap::Blank);
                self.current.open_quote();
                Effect::Quote
            }
            b"ul" | b"ol" | b"menu" | b"dir" => {
                self.current.boundary(item_gap);
                if self.current.in_item() {
                    self.current.tighten();
                }
                let start = self.attributes.number(Attribute::Start).unwrap_or(1);
                self.lists.push(List {
                    next: (name == b"ol").then_some(start),
                    started: false,
                });
                Effect::List
            }
            b"li" => self.start_item(),
            b"dt" => {
                self.current.boundary(Gap::Blank);
                Effect::Block { language: None }
            }
            b"dd" => {
                self.current.boundary(Gap::Line);
                self.current.tighten();
                self.current.open_item(": ".to_owned());
                Effect::Item
            }
            b"table" if self.tables.len() < TABLES_MAX => {
                self.current.boundary(Gap::Blank);
                self.mark_complex();
                let role = self.attributes.get(Attribute::Role);
                self.tables
                    .push(Table::new(matches!(role, Some("presentation" | "none"))));
                Effect::Table
            }
            b"tr" if self.in_collected_table() => {
                if let Some(table) = self.tables.last_mut() {
                    table.start_row();
                }
                Effect::None
            }
            b"td" | b"th" if self.in_collected_table() => {
                let cell = Cell {
                    columns: self.attributes.number(Attribute::Columns).unwrap_or(1),
                    rows: self.attributes.number(Attribute::Rows).unwrap_or(1),
                    ..Cell::default()
                };
                self.writers.push(std::mem::take(&mut self.current));
                Effect::Cell(cell)
            }
            _ if HEADINGS.contains(&name) => {
                let level = HEADINGS.iter().position(|h| *h == name).map_or(1, |i| i + 1);
                self.current.start_heading(level);
                self.mark_complex();
                Effect::Heading { level }
            }
            _ if starts_block(name) || matches!(name, b"tr" | b"td" | b"th" | b"caption") => {
                self.current.boundary(item_gap);
                Effect::Block {
                    language: self.attributes.language(),
                }
            }
            _ => Effect::None,
        }
    }

    fn start_item(&mut self) -> Effect {
        self.current.boundary(Gap::Line);
        let marker = match self.lists.last_mut() {
            Some(list) => {
                if list.started {
                    self.current.tighten();
                }
                match &mut list.next {
                    Some(next) => {
                        let marker = format!("{next}. ");
                        *next = next.saturating_add(1);
                        marker
                    }
                    None => "- ".to_owned(),
                }
            }
            None => "- ".to_owned(),
        };
        self.current.open_item(marker);
        Effect::Item
    }

    /// Whether the innermost table is one whose cells are collected.
    fn in_collected_table(&self) -> bool {
        self.tree.innermost_of(&[b"table"]).is_some() && self.tables.len() > self.writers.len()
    }

    /// The open cell holds something that only fits outside of a table.
    fn mark_complex(&mut self) {
        self.current.complex = true;
    }

    /// The target of a link: absolute when possible, and empty when a reader cannot follow it.
    fn href(&self) -> String {
        let href = self.attributes.get(Attribute::Href).unwrap_or_default();
        let scheme = href.split([':', '/', '?', '#']).next().unwrap_or_default();
        let has_scheme = href.len() > scheme.len() && href.as_bytes().get(scheme.len()) == Some(&b':');
        if has_scheme
            && !matches!(
                scheme.to_ascii_lowercase().as_str(),
                "http" | "https" | "mailto" | "ftp"
            )
        {
            return String::new();
        }
        match &self.base {
            Some(base) if !href.is_empty() && !href.starts_with('#') => {
                base.join(href).map_or_else(|_| href.to_owned(), String::from)
            }
            _ => href.chars().filter(|c| !c.is_control()).collect(),
        }
    }

    fn end(&mut self, name: &[u8]) {
        match name {
            b"br" if self.skipping == 0 => self.current.line_break(),
            // Also when a block inside was never closed.
            b"a" if self.skipping == 0 => self.current.end_link(),
            _ => {}
        }
        let index = if HEADINGS.contains(&name) && self.skipping == 0 {
            self.heading_at
        } else {
            self.tree.closed_by(name)
        };
        if let Some(index) = index {
            self.close_to(index);
        }
    }

    /// Closes the element at `index` and everything in it.
    fn close_to(&mut self, index: usize) {
        while self.tree.len() > index {
            let Some(effect) = self.tree.pop() else { return };
            self.undo(effect);
        }
    }

    fn undo(&mut self, effect: Effect) {
        let item_gap = if self.current.in_item() {
            Gap::Line
        } else {
            Gap::Blank
        };
        match effect {
            Effect::None | Effect::Title => {}
            Effect::Skip => self.skipping = self.skipping.saturating_sub(1),
            Effect::Block { .. } => self.current.boundary(item_gap),
            Effect::Paragraph => self.current.boundary(Gap::Blank),
            Effect::Heading { level } => {
                self.has_h1 |= self.current.end_heading() && level == 1;
                self.heading_at = None;
            }
            Effect::List => {
                self.lists.pop();
                self.current.boundary(item_gap);
            }
            Effect::Item => {
                let written = self.current.close_container();
                if let Some(list) = self.lists.last_mut() {
                    list.started |= written;
                }
                self.current.boundary(Gap::Line);
            }
            Effect::Quote => {
                self.current.close_container();
                self.current.boundary(Gap::Blank);
            }
            Effect::Pre => self.current.end_pre(),
            Effect::Code => self.current.end_code(),
            Effect::Link => self.current.end_link(),
            Effect::Table => {
                let Some(table) = self.tables.pop() else { return };
                self.current.boundary(Gap::Blank);
                match table.render() {
                    Rendered::Grid(text) if text.is_empty() => {}
                    Rendered::Grid(text) => self.current.block(&text),
                    Rendered::Blocks(blocks) => {
                        for block in blocks {
                            self.current.boundary(Gap::Blank);
                            self.current.block(&block);
                        }
                    }
                }
                self.current.boundary(Gap::Blank);
            }
            Effect::Cell(mut cell) => {
                let outer = self.writers.pop().unwrap_or_default();
                let inner = std::mem::replace(&mut self.current, outer);
                cell.complex = inner.complex;
                cell.text = inner.finish();
                if let Some(table) = self.tables.last_mut() {
                    table.add(cell);
                }
            }
        }
    }
}

/// Elements that start on their own line and close an open paragraph.
fn starts_block(name: &[u8]) -> bool {
    matches!(
        name,
        b"address"
            | b"article"
            | b"aside"
            | b"blockquote"
            | b"center"
            | b"dd"
            | b"details"
            | b"dialog"
            | b"dir"
            | b"div"
            | b"dl"
            | b"dt"
            | b"fieldset"
            | b"figcaption"
            | b"figure"
            | b"footer"
            | b"form"
            | b"h1"
            | b"h2"
            | b"h3"
            | b"h4"
            | b"h5"
            | b"h6"
            | b"header"
            | b"hgroup"
            | b"hr"
            | b"legend"
            | b"li"
            | b"listing"
            | b"main"
            | b"menu"
            | b"nav"
            | b"ol"
            | b"p"
            | b"plaintext"
            | b"pre"
            | b"search"
            | b"section"
            | b"summary"
            | b"table"
            | b"ul"
            | b"xmp"
    )
}

/// Elements that cannot be part of a heading line, so a heading that was never closed ends here.
fn ends_heading(name: &[u8]) -> bool {
    matches!(
        name,
        b"p" | b"ul"
            | b"ol"
            | b"menu"
            | b"dl"
            | b"table"
            | b"pre"
            | b"blockquote"
            | b"hr"
            | b"article"
            | b"section"
    ) || HEADINGS.contains(&name)
}
