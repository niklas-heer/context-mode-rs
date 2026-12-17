//! Wildcards: `*`, `?` and `[a-z]` in text, and gitignore-like patterns on paths.

enum Token {
    /// `*`
    Run,
    /// `?`
    One,
    Set {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
    Char(char),
}

impl Token {
    fn accepts(&self, c: char) -> bool {
        match self {
            Self::Run | Self::One => true,
            Self::Char(own) => *own == c,
            Self::Set { negated, ranges } => {
                ranges.iter().any(|(from, to)| (*from..=*to).contains(&c)) != *negated
            }
        }
    }
}

/// Which characters besides `*` are special.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    StarOnly,
    Full,
}

pub fn matches(pattern: &str, text: &str, syntax: Syntax) -> bool {
    let tokens = tokens(pattern, syntax);
    let text: Vec<char> = text.chars().collect();
    let (mut t, mut p) = (0, 0);
    // Where to continue when the last `*` has to take one character more.
    let mut retry: Option<(usize, usize)> = None;
    while let Some(c) = text.get(t) {
        match tokens.get(p) {
            Some(Token::Run) => {
                retry = Some((p + 1, t));
                p += 1;
            }
            Some(token) if token.accepts(*c) => {
                p += 1;
                t += 1;
            }
            _ => match retry {
                Some((after, from)) => {
                    p = after;
                    t = from + 1;
                    retry = Some((after, from + 1));
                }
                None => return false,
            },
        }
    }
    tokens.iter().skip(p).all(|t| matches!(t, Token::Run))
}

fn tokens(pattern: &str, syntax: Syntax) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        let after = rest.get(c.len_utf8()..).unwrap_or_default();
        rest = after;
        out.push(match c {
            '*' => Token::Run,
            '\\' => {
                let escaped = after.chars().next();
                rest = after.get(escaped.map_or(0, char::len_utf8)..).unwrap_or_default();
                Token::Char(escaped.unwrap_or('\\'))
            }
            '?' if syntax == Syntax::Full => Token::One,
            '[' if syntax == Syntax::Full => match set(after) {
                Some((token, tail)) => {
                    rest = tail;
                    token
                }
                None => Token::Char('['),
            },
            c => Token::Char(c),
        });
    }
    out
}

/// The set after a `[`, and the text behind its `]`.
fn set(text: &str) -> Option<(Token, &str)> {
    let (negated, text) = match text.strip_prefix(['!', '^']) {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let end = text.char_indices().skip(1).find(|(_, c)| *c == ']')?.0;
    let members: Vec<char> = text.get(..end)?.chars().collect();
    let mut ranges = Vec::new();
    let mut rest = members.as_slice();
    while let [first, tail @ ..] = rest {
        if let ['-', last, tail @ ..] = tail {
            ranges.push((*first, *last));
            rest = tail;
        } else {
            ranges.push((*first, *first));
            rest = tail;
        }
    }
    Some((Token::Set { negated, ranges }, text.get(end + 1..)?))
}

/// Match path components. A pattern that matches a directory also matches everything below it.
pub fn matches_components(pattern: &[&str], path: &[&str]) -> bool {
    match pattern {
        [] => true,
        ["**", rest @ ..] => {
            (0..=path.len()).any(|skip| matches_components(rest, path.get(skip..).unwrap_or_default()))
        }
        [first, rest @ ..] => path.split_first().is_some_and(|(name, below)| {
            matches(first, name, Syntax::Full) && matches_components(rest, below)
        }),
    }
}
