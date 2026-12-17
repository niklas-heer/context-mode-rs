//! A parser for POSIX shell and the bash syntax that agents use.
//!
//! It is total: every input gives a tree or [`Unparsed`]. Nesting depth and total work are bounded. Operators that
//! only order commands (`;`, `&&`, `||`, `&`) are dropped, because nothing here depends on whether a command runs.

use std::cell::OnceCell;
use std::rc::Rc;

/// Most levels of nesting. Deeper input counts as not parsed.
const MAX_DEPTH: u32 = 64;

/// The text is not shell that this parser understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unparsed;

type Parse<T> = Result<T, Unparsed>;

#[derive(Debug, Clone)]
pub enum Node {
    Simple(Simple),
    /// Commands joined with `|`.
    Pipe(Vec<Self>),
    /// A subshell, block, loop, `if`, `case` or `[[ ]]`.
    Group {
        words: Vec<Word>,
        body: Vec<Self>,
        redirects: Vec<Redirect>,
        subshell: bool,
    },
    Function {
        name: String,
        body: Rc<Self>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct Simple {
    pub assigns: Vec<(String, Word)>,
    pub words: Vec<Word>,
    pub redirects: Vec<Redirect>,
}

/// One shell word after quote removal. Expansions stay in `text` as written.
#[derive(Debug, Clone, Default)]
pub struct Word {
    pub text: String,
    /// Holds an expansion, so the value is not known here.
    pub dynamic: bool,
    /// Holds an unquoted glob or brace expansion.
    pub glob: bool,
    pub vars: Vec<String>,
    pub subs: Vec<Sub>,
}

impl Word {
    pub const fn is_literal(&self) -> bool {
        !self.dynamic && !self.glob
    }
}

/// `$( )`, backticks, `<( )` or `>( )`.
#[derive(Debug, Clone)]
pub struct Sub {
    pub kind: SubKind,
    pub body: Vec<Node>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubKind {
    Text,
    ReadFrom,
    WriteTo,
}

#[derive(Debug, Clone)]
pub struct Redirect {
    pub fd: Option<u32>,
    pub op: RedirectOp,
    pub target: Word,
    /// Filled when the parser reaches the end of the line.
    pub heredoc: Option<Rc<OnceCell<Word>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectOp {
    In,
    Out,
    /// `&>` and `>&file`.
    OutBoth,
    /// `>&1`, `<&0`, `>&-`.
    Dup,
    HereDoc,
    HereString,
}

struct PendingHeredoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
    body: Rc<OnceCell<Word>>,
}

#[derive(Clone, Copy)]
enum End {
    Eof,
    Paren,
    Case,
    Keyword(&'static [&'static str]),
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: u32,
    /// Work left. Only text that is read twice is charged.
    fuel: usize,
    heredocs: Vec<PendingHeredoc>,
}

pub fn parse(src: &str) -> Parse<Vec<Node>> {
    Parser::new(src, 0, src.len().saturating_mul(16).saturating_add(4_096)).list(End::Eof)
}

const fn is_meta(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b'(' | b')' | b'<' | b'>'
    )
}

const fn is_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl<'a> Parser<'a> {
    const fn new(src: &'a str, depth: u32, fuel: usize) -> Self {
        Self {
            src,
            pos: 0,
            depth,
            fuel,
            heredocs: Vec::new(),
        }
    }

    fn at(&self, offset: usize) -> Option<u8> {
        self.src.as_bytes().get(self.pos + offset).copied()
    }

    fn byte(&self) -> Option<u8> {
        self.at(0)
    }

    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or_default()
    }

    fn since(&self, start: usize) -> &'a str {
        self.src.get(start..self.pos).unwrap_or_default()
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.rest().starts_with(text);
        if found {
            self.pos += text.len();
        }
        found
    }

    fn take_while(&mut self, accept: impl Fn(u8) -> bool) -> &'a str {
        let start = self.pos;
        while self.byte().is_some_and(&accept) {
            self.pos += 1;
        }
        self.since(start)
    }

    /// Append the character at the cursor.
    fn push_char(&mut self, out: &mut String) {
        if let Some(c) = self.rest().chars().next() {
            out.push(c);
            self.pos += c.len_utf8();
        }
    }

    fn spend(&mut self, amount: usize) -> Parse<()> {
        self.fuel = self.fuel.checked_sub(amount).ok_or(Unparsed)?;
        Ok(())
    }

    fn nested<T>(&mut self, run: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        if self.depth >= MAX_DEPTH || self.fuel == 0 {
            return Err(Unparsed);
        }
        self.depth += 1;
        let result = run(self);
        self.depth -= 1;
        result
    }

    /// Spaces, line continuations and a comment.
    fn blanks(&mut self) {
        loop {
            match self.byte() {
                Some(b' ' | b'\t' | b'\r') => self.pos += 1,
                Some(b'\\') if self.at(1) == Some(b'\n') => self.pos += 2,
                Some(b'#') => {
                    self.take_while(|b| b != b'\n');
                }
                _ => return,
            }
        }
    }

    fn blank_lines(&mut self) -> Parse<()> {
        loop {
            self.blanks();
            if self.byte() != Some(b'\n') {
                return Ok(());
            }
            self.pos += 1;
            self.heredoc_bodies()?;
        }
    }

    fn heredoc_bodies(&mut self) -> Parse<()> {
        for doc in std::mem::take(&mut self.heredocs) {
            let mut text = String::new();
            while self.pos < self.src.len() {
                let line = self.take_while(|b| b != b'\n');
                self.pos += usize::from(self.byte() == Some(b'\n'));
                let line = if doc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if line == doc.delimiter {
                    break;
                }
                text.push_str(line);
                text.push('\n');
            }
            let word = if doc.quoted {
                Word {
                    text,
                    ..Word::default()
                }
            } else {
                self.reparse(&text, |p| {
                    let mut word = Word::default();
                    p.double_quoted(&mut word, None)?;
                    Ok(word)
                })?
            };
            let _ = doc.body.set(word);
        }
        Ok(())
    }

    /// Run a parser over text that is not a part of `src` as it stands.
    fn reparse<T>(&mut self, text: &str, run: impl FnOnce(&mut Parser<'_>) -> Parse<T>) -> Parse<T> {
        self.spend(text.len())?;
        if self.depth >= MAX_DEPTH {
            return Err(Unparsed);
        }
        let mut inner = Parser::new(text, self.depth + 1, self.fuel);
        let result = run(&mut inner);
        self.fuel = inner.fuel;
        result
    }

    fn keyword(&self) -> Option<&'a str> {
        let rest = self.rest();
        let len = match self.byte()? {
            b'{' | b'}' | b'!' => 1,
            b'[' if rest.starts_with("[[") => 2,
            b'a'..=b'z' => rest.bytes().take_while(u8::is_ascii_lowercase).count(),
            _ => return None,
        };
        let ends = self.at(len).is_none_or(is_meta);
        ends.then(|| rest.get(..len)).flatten()
    }

    fn expect_keyword(&mut self, word: &str) -> Parse<()> {
        if self.keyword() == Some(word) {
            self.pos += word.len();
            Ok(())
        } else {
            Err(Unparsed)
        }
    }

    fn at_end(&self, end: End) -> Parse<bool> {
        let found = match end {
            End::Eof => self.pos >= self.src.len(),
            End::Paren => self.byte() == Some(b')'),
            End::Case => {
                self.rest().starts_with(";;")
                    || self.rest().starts_with(";&")
                    || self.keyword() == Some("esac")
            }
            End::Keyword(words) => self.keyword().is_some_and(|k| words.contains(&k)),
        };
        if found || self.pos < self.src.len() {
            Ok(found)
        } else {
            Err(Unparsed)
        }
    }

    fn list(&mut self, end: End) -> Parse<Vec<Node>> {
        let mut nodes = Vec::new();
        loop {
            self.blank_lines()?;
            if self.at_end(end)? {
                return Ok(nodes);
            }
            nodes.push(self.pipeline()?);
            self.blanks();
            if self.at_end(end).unwrap_or(false) {
                continue;
            }
            match self.byte() {
                Some(b';') if matches!(self.at(1), Some(b';' | b'&')) => return Err(Unparsed),
                Some(b';') => self.pos += 1,
                Some(b'&') => self.pos += if self.at(1) == Some(b'&') { 2 } else { 1 },
                // A single `|` was consumed by the pipeline.
                Some(b'|') => self.pos += 2,
                Some(b')') => return Err(Unparsed),
                _ => {}
            }
        }
    }

    fn pipeline(&mut self) -> Parse<Node> {
        let mut stages = Vec::new();
        loop {
            self.blanks();
            while let Some(k @ ("!" | "time")) = self.keyword() {
                self.pos += k.len();
                self.blanks();
                if k == "time" && self.rest().starts_with("-p ") {
                    self.pos += 2;
                    self.blanks();
                }
            }
            stages.push(self.nested(Self::command)?);
            self.blanks();
            if self.byte() != Some(b'|') || self.at(1) == Some(b'|') {
                break;
            }
            self.pos += 1;
            self.eat("&");
            self.blank_lines()?;
        }
        match (stages.len(), stages.pop()) {
            (1, Some(only)) => Ok(only),
            (_, Some(last)) => {
                stages.push(last);
                Ok(Node::Pipe(stages))
            }
            _ => Err(Unparsed),
        }
    }

    fn command(&mut self) -> Parse<Node> {
        let Some(keyword) = self.keyword() else {
            if self.byte() == Some(b'(') {
                if self.rest().starts_with("((") {
                    let mut word = Word::default();
                    if self.arithmetic(&mut word, 2) {
                        return self.group(vec![word], Vec::new(), false);
                    }
                }
                self.pos += 1;
                let body = self.list(End::Paren)?;
                self.pos += 1;
                return self.group(Vec::new(), body, true);
            }
            return self.simple();
        };
        let start = self.pos;
        self.pos += keyword.len();
        match keyword {
            "if" => {
                let mut body = Vec::new();
                loop {
                    body.extend(self.list(End::Keyword(&["then"]))?);
                    self.expect_keyword("then")?;
                    body.extend(self.list(End::Keyword(&["elif", "else", "fi"]))?);
                    if !self.eat("elif") {
                        break;
                    }
                }
                if self.eat("else") {
                    body.extend(self.list(End::Keyword(&["fi"]))?);
                }
                self.expect_keyword("fi")?;
                self.group(Vec::new(), body, false)
            }
            "while" | "until" => {
                let mut body = self.list(End::Keyword(&["do"]))?;
                body.extend(self.do_block()?);
                self.group(Vec::new(), body, false)
            }
            "for" | "select" => {
                let words = self.for_header()?;
                let body = self.do_block()?;
                self.group(words, body, false)
            }
            "case" => self.case(),
            "{" => {
                let body = self.list(End::Keyword(&["}"]))?;
                self.pos += 1;
                self.group(Vec::new(), body, false)
            }
            "[[" => {
                let words = self.condition()?;
                self.group(words, Vec::new(), false)
            }
            "function" => {
                self.blanks();
                let name = self.word()?.text;
                self.blanks();
                if self.eat("(") {
                    self.blanks();
                    if !self.eat(")") {
                        return Err(Unparsed);
                    }
                }
                self.function_body(name)
            }
            "then" | "elif" | "else" | "fi" | "do" | "done" | "esac" | "}" | "in" => Err(Unparsed),
            _ => {
                self.pos = start;
                self.simple()
            }
        }
    }

    fn function_body(&mut self, name: String) -> Parse<Node> {
        self.blank_lines()?;
        let body = Rc::new(self.nested(Self::command)?);
        Ok(Node::Function { name, body })
    }

    fn do_block(&mut self) -> Parse<Vec<Node>> {
        self.blank_lines()?;
        if self.keyword() == Some("{") {
            self.pos += 1;
            let body = self.list(End::Keyword(&["}"]))?;
            self.pos += 1;
            return Ok(body);
        }
        self.expect_keyword("do")?;
        let body = self.list(End::Keyword(&["done"]))?;
        self.expect_keyword("done")?;
        Ok(body)
    }

    /// What stands between `for` and `do`.
    fn for_header(&mut self) -> Parse<Vec<Word>> {
        self.blanks();
        let mut words = Vec::new();
        if self.rest().starts_with("((") {
            let mut word = Word::default();
            if !self.arithmetic(&mut word, 2) {
                return Err(Unparsed);
            }
            words.push(word);
        } else {
            self.word()?;
            self.blank_lines()?;
            if self.keyword() == Some("in") {
                self.pos += 2;
                words = self.words()?;
            }
        }
        self.blanks();
        self.eat(";");
        Ok(words)
    }

    /// Words up to the next operator.
    fn words(&mut self) -> Parse<Vec<Word>> {
        let mut words = Vec::new();
        loop {
            self.blanks();
            let substitution = matches!(self.byte(), Some(b'<' | b'>')) && self.at(1) == Some(b'(');
            if !substitution && self.byte().is_none_or(is_meta) {
                return Ok(words);
            }
            words.push(self.word()?);
        }
    }

    fn case(&mut self) -> Parse<Node> {
        self.blanks();
        let mut words = vec![self.word()?];
        self.blank_lines()?;
        self.expect_keyword("in")?;
        let mut body = Vec::new();
        loop {
            self.blank_lines()?;
            if self.keyword() == Some("esac") {
                self.pos += 4;
                return self.group(words, body, false);
            }
            self.eat("(");
            loop {
                let patterns = self.words()?;
                if patterns.is_empty() {
                    return Err(Unparsed);
                }
                words.extend(patterns);
                if !self.eat("|") {
                    break;
                }
            }
            if !self.eat(")") {
                return Err(Unparsed);
            }
            body.extend(self.list(End::Case)?);
            let _ = self.eat(";;&") || self.eat(";;") || self.eat(";&");
        }
    }

    /// The inside of `[[ ]]`, where `<`, `>`, `(`, `&&` and `||` do not separate commands.
    fn condition(&mut self) -> Parse<Vec<Word>> {
        let mut words = Vec::new();
        loop {
            self.blank_lines()?;
            let start = self.pos;
            match self.byte() {
                None => return Err(Unparsed),
                Some(b) if is_meta(b) => self.pos += 1,
                Some(_) => {
                    let word = self.word()?;
                    if self.since(start) == "]]" {
                        return Ok(words);
                    }
                    words.push(word);
                }
            }
        }
    }

    fn group(&mut self, words: Vec<Word>, body: Vec<Node>, subshell: bool) -> Parse<Node> {
        let mut redirects = Vec::new();
        loop {
            self.blanks();
            let Some(redirect) = self.redirect()? else {
                break;
            };
            redirects.push(redirect);
        }
        Ok(Node::Group {
            words,
            body,
            redirects,
            subshell,
        })
    }

    fn simple(&mut self) -> Parse<Node> {
        let mut simple = Simple::default();
        let start = self.pos;
        loop {
            self.blanks();
            if let Some(redirect) = self.redirect()? {
                simple.redirects.push(redirect);
                continue;
            }
            match self.byte() {
                Some(b'(') => {
                    self.pos += 1;
                    self.blanks();
                    let name = simple.words.pop().filter(Word::is_literal);
                    let definition = simple.words.is_empty() && simple.assigns.is_empty();
                    return match name {
                        Some(name) if definition && self.eat(")") => self.function_body(name.text),
                        _ => Err(Unparsed),
                    };
                }
                Some(b'<' | b'>') => {}
                b if b.is_none_or(is_meta) => break,
                _ => {}
            }
            let word_start = self.pos;
            let mut word = self.word()?;
            if self.byte() == Some(b'(') && self.since(word_start).ends_with('=') {
                self.array(&mut word)?;
            }
            match assignment(self.since(word_start)) {
                Some(name) if simple.words.is_empty() => {
                    let value = word.text.split_once('=').map(|(_, v)| v.to_owned());
                    word.text = value.unwrap_or_default();
                    simple.assigns.push((name.to_owned(), word));
                }
                _ => simple.words.push(word),
            }
        }
        if self.pos == start {
            return Err(Unparsed);
        }
        Ok(Node::Simple(simple))
    }

    /// `name=( … )`
    fn array(&mut self, word: &mut Word) -> Parse<()> {
        self.pos += 1;
        loop {
            self.blank_lines()?;
            if self.eat(")") {
                return Ok(());
            }
            let items = self.words()?;
            if items.is_empty() {
                return Err(Unparsed);
            }
            for item in items {
                word.vars.extend(item.vars);
                word.subs.extend(item.subs);
            }
            word.dynamic = true;
        }
    }

    fn redirect(&mut self) -> Parse<Option<Redirect>> {
        let start = self.pos;
        let digits = self.take_while(|b| b.is_ascii_digit());
        let fd = digits.parse().ok();
        let procsub =
            digits.is_empty() && matches!(self.byte(), Some(b'<' | b'>')) && self.at(1) == Some(b'(');
        let op = if procsub {
            None
        } else if self.eat("<<<") {
            Some(RedirectOp::HereString)
        } else if self.eat("<<") {
            return self.heredoc(fd).map(Some);
        } else if self.eat("<&") || self.eat(">&") {
            Some(RedirectOp::Dup)
        } else if self.eat("<>") || self.eat("<") {
            Some(RedirectOp::In)
        } else if self.eat(">>") || self.eat(">|") || self.eat(">") {
            Some(RedirectOp::Out)
        } else if digits.is_empty() && (self.eat("&>>") || self.eat("&>")) {
            Some(RedirectOp::OutBoth)
        } else {
            None
        };
        let Some(op) = op else {
            self.pos = start;
            return Ok(None);
        };
        self.blanks();
        let target_start = self.pos;
        let target = self.word()?;
        if self.pos == target_start {
            return Err(Unparsed);
        }
        let duplicates = target.text.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        let op = match op {
            RedirectOp::Dup if !duplicates => RedirectOp::OutBoth,
            op => op,
        };
        Ok(Some(Redirect {
            fd,
            op,
            target,
            heredoc: None,
        }))
    }

    fn heredoc(&mut self, fd: Option<u32>) -> Parse<Redirect> {
        let strip_tabs = self.eat("-");
        self.blanks();
        let start = self.pos;
        let target = self.word()?;
        let body = Rc::new(OnceCell::new());
        self.heredocs.push(PendingHeredoc {
            delimiter: target.text.clone(),
            strip_tabs,
            quoted: self.since(start).contains(['\'', '"', '\\']),
            body: Rc::clone(&body),
        });
        Ok(Redirect {
            fd,
            op: RedirectOp::HereDoc,
            target,
            heredoc: Some(body),
        })
    }

    fn word(&mut self) -> Parse<Word> {
        let mut word = Word::default();
        loop {
            let Some(b) = self.byte() else {
                return Ok(word);
            };
            match b {
                b'<' | b'>' if self.at(1) == Some(b'(') => {
                    let kind = if b == b'<' {
                        SubKind::ReadFrom
                    } else {
                        SubKind::WriteTo
                    };
                    self.substitution(&mut word, kind)?;
                }
                _ if is_meta(b) => return Ok(word),
                b'\\' => {
                    self.pos += 1;
                    if self.byte() == Some(b'\n') {
                        self.pos += 1;
                    } else {
                        self.push_char(&mut word.text);
                    }
                }
                b'\'' => {
                    self.pos += 1;
                    let text = self.take_while(|b| b != b'\'');
                    word.text.push_str(text);
                    if !self.eat("'") {
                        return Err(Unparsed);
                    }
                }
                b'"' => {
                    self.pos += 1;
                    self.double_quoted(&mut word, Some(b'"'))?;
                }
                b'$' => self.dollar(&mut word, false)?,
                b'`' => self.backticks(&mut word)?,
                b'?' | b'*' | b'+' | b'@' | b'!' if self.at(1) == Some(b'(') => {
                    self.extended_glob(&mut word)?;
                }
                _ => {
                    word.glob |= matches!(b, b'*' | b'?' | b'[') || (b == b'{' && self.brace_expansion());
                    self.push_char(&mut word.text);
                }
            }
        }
    }

    /// Whether a `{` at the cursor starts `{a,b}` or `{1..9}`.
    fn brace_expansion(&self) -> bool {
        let inside = self
            .rest()
            .split(|c: char| c == '}' || c.is_whitespace())
            .next()
            .unwrap_or_default();
        inside.contains(',') || inside.contains("..")
    }

    /// `?(a|b)` and its relatives.
    fn extended_glob(&mut self, word: &mut Word) -> Parse<()> {
        let start = self.pos;
        let mut open = 0_u32;
        self.pos += 1;
        loop {
            match self.byte() {
                Some(b'(') => open += 1,
                Some(b')') => open -= 1,
                Some(b'\n') | None => return Err(Unparsed),
                _ => {}
            }
            self.pos += 1;
            if open == 0 {
                word.glob = true;
                word.text.push_str(self.since(start));
                return Ok(());
            }
        }
    }

    /// Text with expansions up to `close`, or up to the end for a heredoc body.
    fn double_quoted(&mut self, word: &mut Word, close: Option<u8>) -> Parse<()> {
        loop {
            match self.byte() {
                None if close.is_none() => return Ok(()),
                None => return Err(Unparsed),
                b if b == close => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(b'\\') => {
                    self.pos += 1;
                    match self.byte() {
                        Some(b'\n') => self.pos += 1,
                        Some(b'$' | b'`' | b'\\') => self.push_char(&mut word.text),
                        b if b.is_some() && b == close => self.push_char(&mut word.text),
                        _ => word.text.push('\\'),
                    }
                }
                Some(b'$') => self.dollar(word, true)?,
                Some(b'`') => self.backticks(word)?,
                Some(_) => self.push_char(&mut word.text),
            }
        }
    }

    fn dollar(&mut self, word: &mut Word, quoted: bool) -> Parse<()> {
        let start = self.pos;
        match self.at(1) {
            Some(b'(') => {
                if self.at(2) == Some(b'(') && self.arithmetic(word, 3) {
                    return Ok(());
                }
                self.substitution(word, SubKind::Text)
            }
            Some(b'{') => self.nested(|p| p.parameter(word, quoted)),
            Some(b'\'') if !quoted => {
                self.pos += 2;
                self.ansi_c(word)
            }
            Some(b'"') if !quoted => {
                self.pos += 1;
                Ok(())
            }
            Some(b) if is_name(b) => {
                self.pos += 1;
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    let name = self.take_while(is_name);
                    word.vars.push(name.to_owned());
                }
                word.dynamic = true;
                word.text.push_str(self.since(start));
                Ok(())
            }
            Some(b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!') => {
                self.pos += 2;
                word.dynamic = true;
                word.text.push_str(self.since(start));
                Ok(())
            }
            _ => {
                self.push_char(&mut word.text);
                Ok(())
            }
        }
    }

    /// `$( … )`, `<( … )` or `>( … )` with the cursor on the first character.
    fn substitution(&mut self, word: &mut Word, kind: SubKind) -> Parse<()> {
        let start = self.pos;
        self.pos += 2;
        let body = self.nested(|p| p.list(End::Paren))?;
        self.pos += 1;
        word.subs.push(Sub { kind, body });
        word.dynamic = true;
        word.text.push_str(self.since(start));
        Ok(())
    }

    /// `${ … }`
    fn parameter(&mut self, word: &mut Word, quoted: bool) -> Parse<()> {
        let start = self.pos;
        self.pos += 2;
        self.take_while(|b| matches!(b, b'#' | b'!'));
        let name = self.take_while(is_name).to_owned();
        let mut inner = Word::default();
        loop {
            match self.byte() {
                None => return Err(Unparsed),
                Some(b'}') => break,
                Some(b'\\') => {
                    self.pos += 1;
                    self.push_char(&mut inner.text);
                }
                Some(b'\'') if !quoted => {
                    self.pos += 1;
                    self.take_while(|b| b != b'\'');
                    self.pos += 1;
                }
                Some(b'"') => {
                    self.pos += 1;
                    self.double_quoted(&mut inner, Some(b'"'))?;
                }
                Some(b'$') => self.dollar(&mut inner, quoted)?,
                Some(b'`') => self.backticks(&mut inner)?,
                Some(_) => self.push_char(&mut inner.text),
            }
        }
        self.pos += 1;
        word.vars.push(name);
        word.vars.extend(inner.vars);
        word.subs.extend(inner.subs);
        word.dynamic = true;
        word.text.push_str(self.since(start));
        Ok(())
    }

    /// `(( … ))` after an opening of `open` bytes. Gives false and leaves the cursor when it is something else,
    /// such as `$( (a) (b) )`.
    fn arithmetic(&mut self, word: &mut Word, open: usize) -> bool {
        let start = self.pos;
        let subs = word.subs.len();
        let mut scratch = Word::default();
        self.pos += open;
        let mut level = 0_u32;
        let closed = loop {
            match self.byte() {
                None => break false,
                Some(b'(') => {
                    level += 1;
                    self.pos += 1;
                }
                Some(b')') if level > 0 => {
                    level -= 1;
                    self.pos += 1;
                }
                Some(b')') => break self.eat("))"),
                Some(b'$') => {
                    if self.nested(|p| p.dollar(&mut scratch, true)).is_err() {
                        break false;
                    }
                }
                Some(b'`') => {
                    if self.backticks(&mut scratch).is_err() {
                        break false;
                    }
                }
                Some(_) => self.pos += 1,
            }
        };
        if closed {
            word.subs.extend(scratch.subs);
            word.vars.extend(scratch.vars);
            word.dynamic = true;
            word.text.push_str(self.since(start));
        } else {
            self.fuel = self.fuel.saturating_sub(self.pos - start);
            self.pos = start;
            word.subs.truncate(subs);
        }
        closed
    }

    fn backticks(&mut self, word: &mut Word) -> Parse<()> {
        let start = self.pos;
        let mut text = String::new();
        self.pos += 1;
        loop {
            match self.byte() {
                None => return Err(Unparsed),
                Some(b'`') => break,
                Some(b'\\') if matches!(self.at(1), Some(b'$' | b'`' | b'\\')) => {
                    self.pos += 1;
                    self.push_char(&mut text);
                }
                Some(_) => self.push_char(&mut text),
            }
        }
        self.pos += 1;
        let body = self.reparse(&text, |p| p.list(End::Eof))?;
        word.subs.push(Sub {
            kind: SubKind::Text,
            body,
        });
        word.dynamic = true;
        word.text.push_str(self.since(start));
        Ok(())
    }

    /// `$'…'` after its opening quote.
    fn ansi_c(&mut self, word: &mut Word) -> Parse<()> {
        loop {
            match self.byte() {
                None => return Err(Unparsed),
                Some(b'\'') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let Some(kind) = self.byte() else {
                        return Err(Unparsed);
                    };
                    if let b'0'..=b'7' = kind {
                        self.code_point(word, 3, 8);
                        continue;
                    }
                    let plain = match kind {
                        b'n' => Some('\n'),
                        b't' => Some('\t'),
                        b'r' => Some('\r'),
                        b'a' | b'b' | b'f' | b'v' | b'e' | b'E' => Some(' '),
                        _ => None,
                    };
                    match (kind, plain) {
                        (_, Some(c)) => {
                            word.text.push(c);
                            self.pos += 1;
                        }
                        (b'x' | b'u' | b'U', None) => {
                            self.pos += 1;
                            let digits = match kind {
                                b'x' => 2,
                                b'u' => 4,
                                _ => 8,
                            };
                            self.code_point(word, digits, 16);
                        }
                        _ => self.push_char(&mut word.text),
                    }
                }
                Some(_) => self.push_char(&mut word.text),
            }
        }
    }

    fn code_point(&mut self, word: &mut Word, most: usize, radix: u32) {
        let digits: String = self
            .rest()
            .chars()
            .take(most)
            .take_while(|c| c.is_digit(radix))
            .collect();
        self.pos += digits.len();
        let value = u32::from_str_radix(&digits, radix).ok();
        word.text.extend(value.and_then(char::from_u32));
    }
}

/// The variable name when `raw` is `NAME=…`, `NAME+=…` or `NAME[…]=…`.
fn assignment(raw: &str) -> Option<&str> {
    let (left, _) = raw.split_once('=')?;
    let left = left.strip_suffix('+').unwrap_or(left);
    let name = left.split_once('[').map_or(left, |(name, _)| name);
    let valid = name.bytes().all(is_name) && name.bytes().next().is_some_and(|b| !b.is_ascii_digit());
    valid.then_some(name)
}
