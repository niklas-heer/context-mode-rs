//! From what a user types to terms, and finding those terms again in a text.

use std::collections::HashSet;

use crate::words::{fold, is_cjk, pairs, tokens};

/// More terms than this do not make a query better.
const TERMS_MAX: usize = 32;
const TERM_MAX: usize = 200;
/// Shortest text that the trigram index can find.
pub const TRIGRAM_MIN: usize = 3;

/// Words that nearly every English text has. They cost time and say nothing, so they count only when a query has
/// no other words.
const COMMON: [&str; 44] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from", "has",
    "have", "how", "i", "if", "in", "is", "it", "its", "me", "my", "of", "on", "or", "our", "that", "the",
    "their", "there", "this", "to", "was", "we", "were", "what", "when", "where", "which", "with", "you",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Word,
    /// A run of characters without spaces between words.
    Cjk,
    /// An identifier, a path, or anything else with inner punctuation or capitals (SE-3).
    Identifier,
    /// Only punctuation, such as `!==`.
    Symbols,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub text: String,
    pub kind: Kind,
}

impl Term {
    pub fn new(text: &str) -> Option<Self> {
        let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
        let kind = if letters == 0 {
            Kind::Symbols
        } else if text.chars().all(is_cjk) {
            Kind::Cjk
        } else if letters < text.chars().count() || has_hump(text) {
            Kind::Identifier
        } else {
            Kind::Word
        };
        let usable = kind != Kind::Symbols || text.chars().count() >= TRIGRAM_MIN;
        usable.then(|| Self {
            text: text.to_owned(),
            kind,
        })
    }

    /// Full-text expression for the word index. Only quoted strings reach the engine, so nothing that a user types
    /// is read as syntax. `None` when the word index cannot find the term.
    pub fn expression(&self) -> Option<String> {
        match self.kind {
            Kind::Symbols => None,
            Kind::Word | Kind::Identifier => Some(quote(&self.text)),
            Kind::Cjk => {
                let pairs = pairs(&self.text);
                Some(if pairs.is_empty() {
                    format!("{}*", quote(&self.text))
                } else {
                    quote(&pairs.join(" "))
                })
            }
        }
    }

    /// Expression for the trigram index.
    pub fn substring(&self) -> Option<String> {
        (self.text.chars().count() >= TRIGRAM_MIN).then(|| quote(&self.text))
    }

    /// Smaller terms to try when this one is nowhere: the pairs of a CJK run, the words of an identifier. Parts of
    /// two letters, such as file endings, are in every text and count only when there is nothing longer.
    pub fn parts(&self) -> Vec<Self> {
        let parts = match self.kind {
            Kind::Cjk => pairs(&self.text),
            Kind::Identifier => tokens(&self.text).flat_map(|(_, t)| humps(t)).collect(),
            Kind::Word | Kind::Symbols => Vec::new(),
        };
        let long = |p: &String| p.chars().count() >= TRIGRAM_MIN;
        let least = if self.kind == Kind::Identifier && parts.iter().any(long) {
            TRIGRAM_MIN
        } else {
            2
        };
        let new = |p: &String| p.chars().count() >= least && *p != self.text;
        parts
            .iter()
            .filter(|p| new(p))
            .filter_map(|p| Self::new(p))
            .collect()
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn has_hump(text: &str) -> bool {
    text.chars()
        .zip(text.chars().skip(1))
        .any(|(a, b)| a.is_lowercase() && b.is_uppercase())
}

/// `getUserName` → `get`, `User`, `Name`.
fn humps(word: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut before = None;
    for c in word.chars() {
        let starts = before.is_none_or(|b: char| b.is_lowercase() && c.is_uppercase());
        match out.last_mut().filter(|_| !starts) {
            Some(last) => last.push(c),
            None => out.push(c.to_string()),
        }
        before = Some(c);
    }
    out
}

/// Distinct terms of a query in order.
pub fn parse(query: &str) -> Vec<Term> {
    let mut seen = HashSet::new();
    let mut terms: Vec<Term> = query
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(trim)
        .flat_map(split_scripts)
        .filter(|t| t.len() <= TERM_MAX)
        .filter_map(Term::new)
        .filter(|t| seen.insert(t.text.to_lowercase()))
        .collect();
    let common = |t: &Term| COMMON.contains(&t.text.to_lowercase().as_str());
    if !terms.iter().all(common) {
        terms.retain(|t| !common(t));
    }
    terms.truncate(TERMS_MAX);
    terms
}

/// Drop quotes, brackets and sentence punctuation around a word. A term of symbols alone stays as it is.
fn trim(word: &str) -> &str {
    let inner = word
        .trim_start_matches(|c| "\"'`([{<,;:!?*".contains(c))
        .trim_end_matches(|c| "\"'`)]}>,;:!?*.".contains(c));
    if inner.contains(char::is_alphanumeric) {
        inner
    } else {
        word
    }
}

/// Cut where CJK characters meet others, because the index cuts there too.
fn split_scripts(word: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = word;
    while let Some(first) = rest.chars().next() {
        let cjk = is_cjk(first);
        let end = rest.find(|c| is_cjk(c) != cjk).unwrap_or(rest.len());
        let (head, tail) = rest.split_at(end);
        out.push(head);
        rest = tail;
    }
    out
}

/// A place in a text where a term is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub at: usize,
    pub len: usize,
    pub term: usize,
    /// The word itself and not just a related form.
    pub exact: bool,
}

/// Finds terms in a text without the index, for snippets and excerpts.
///
/// The index compares stems. Here two words are related when they share a beginning, which is enough to find the
/// place: `authenticate` and `authentication`.
pub struct Finder {
    words: Vec<(usize, String)>,
    substrings: Vec<(usize, String)>,
}

impl Finder {
    pub fn new(terms: &[Term]) -> Self {
        let mut out = Self {
            words: Vec::new(),
            substrings: Vec::new(),
        };
        for (i, term) in terms.iter().enumerate() {
            if term.kind == Kind::Word {
                let mut word = String::new();
                fold(&term.text, &mut word);
                out.words.push((i, word));
            } else {
                out.substrings.push((i, term.text.to_ascii_lowercase()));
            }
        }
        out
    }

    /// Calls `found` for each match: first words in order, then substrings.
    pub fn each(&self, text: &str, mut found: impl FnMut(Found)) {
        if !self.words.is_empty() {
            let mut folded = String::new();
            for (at, token) in tokens(text) {
                // Most words start in another way than any term, and folding is the slow part.
                if !self.words.iter().any(|(_, w)| starts_alike(token, w)) {
                    continue;
                }
                fold(token, &mut folded);
                for (term, word) in &self.words {
                    if let Some(exact) = relation(&folded, word) {
                        found(Found {
                            at,
                            len: token.len(),
                            term: *term,
                            exact,
                        });
                    }
                }
            }
        }
        if !self.substrings.is_empty() {
            // ASCII lower case keeps all byte offsets.
            let lower = text.to_ascii_lowercase();
            for (term, needle) in &self.substrings {
                for (at, m) in lower.match_indices(needle.as_str()) {
                    found(Found {
                        at,
                        len: m.len(),
                        term: *term,
                        exact: true,
                    });
                }
            }
        }
    }
}

/// False when [`relation`] cannot find the two related. `word` is folded and `token` is not.
fn starts_alike(token: &str, word: &str) -> bool {
    let pairs = token.bytes().zip(word.bytes()).take(3);
    pairs
        .take_while(|(t, _)| t.is_ascii())
        .all(|(t, w)| t.to_ascii_lowercase() == w)
}

/// `Some(true)` for the same word, `Some(false)` for a likely other form of it.
fn relation(a: &str, b: &str) -> Option<bool> {
    if a == b {
        return Some(true);
    }
    if a.bytes().next() != b.bytes().next() {
        return None;
    }
    let shared = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    (shared >= 3 && shared + 2 >= a.len().min(b.len())).then_some(false)
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;

    fn kinds(query: &str) -> Vec<(String, Kind)> {
        parse(query).into_iter().map(|t| (t.text, t.kind)).collect()
    }

    #[test]
    fn terms_have_the_kind_that_decides_the_index() {
        let want = [
            ("login", Kind::Word),
            ("src/auth.rs", Kind::Identifier),
            ("getUser", Kind::Identifier),
            ("--no-cache", Kind::Identifier),
            (".env", Kind::Identifier),
            ("!==", Kind::Symbols),
            ("认证", Kind::Cjk),
        ];
        let query = "How does the \"login\" (src/auth.rs): getUser --no-cache .env !== && 认证?";
        let want: Vec<_> = want.iter().map(|(t, k)| ((*t).to_owned(), *k)).collect();
        assert_eq!(kinds(query), want);
        assert_eq!(
            kinds("to be OR"),
            [("to", Kind::Word), ("be", Kind::Word), ("OR", Kind::Word)].map(|(t, k)| (t.to_owned(), k))
        );
        assert_eq!(parse(" \t\n\0 ; "), []);
    }

    #[test]
    fn identifiers_fall_apart_into_words() {
        let parts = Term::new("my_mod::getUserName").unwrap().parts();
        let parts: Vec<_> = parts.into_iter().map(|t| t.text).collect();
        assert_eq!(parts, ["mod", "get", "User", "Name"]);
    }

    #[test]
    fn finds_other_forms_and_accents() {
        let finder = Finder::new(&parse("authenticate cafe src/a.rs"));
        let text = "Authentication at the Café in SRC/a.rs, not a cat";
        let mut found = Vec::new();
        finder.each(text, |f| found.push((&text[f.at..f.at + f.len], f.exact)));
        assert_eq!(
            found,
            [("Authentication", false), ("Café", true), ("SRC/a.rs", true)]
        );
    }
}
