//! The redaction floor (HK-12). Finds secrets and replaces them with `[redacted:<kind>]`.
//!
//! The scan is written by hand and not a set of regular expressions. A hook is a new process for each event, and
//! compiling the expressions would cost more than the scan of a usual event. One pass looks for the first three bytes
//! of each marker. Only where they match does a rule look closer.

use std::ops::Range;

use cm_core::policy::Redacted;

/// A secret format with a fixed start.
struct Token {
    start: &'static str,
    kind: &'static str,
    /// Bytes allowed after the start.
    body: fn(u8) -> bool,
    /// Number of bytes in the body. It must also hold a digit, which keeps out plain words.
    len: Range<usize>,
}

const fn alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

const fn url_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

const fn upper_alnum(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

const fn dotted(b: u8) -> bool {
    url_safe(b) || b == b'.'
}

const fn token(
    start: &'static str,
    kind: &'static str,
    body: fn(u8) -> bool,
    fewest: usize,
    most: usize,
) -> Token {
    Token {
        start,
        kind,
        body,
        len: fewest..most + 1,
    }
}

/// This much of a value decides whether it is a secret. Then all of it goes, however long it is.
const PROBE: usize = 512;

const TOKENS: [Token; 42] = [
    token("AKIA", "aws-key", upper_alnum, 16, 16),
    token("ASIA", "aws-key", upper_alnum, 16, 16),
    token("ABIA", "aws-key", upper_alnum, 16, 16),
    token("ACCA", "aws-key", upper_alnum, 16, 16),
    token("github_pat_", "github-token", url_safe, 40, PROBE),
    token("ghp_", "github-token", alnum, 30, PROBE),
    token("gho_", "github-token", alnum, 30, PROBE),
    token("ghu_", "github-token", alnum, 30, PROBE),
    token("ghs_", "github-token", dotted, 30, PROBE),
    token("ghr_", "github-token", alnum, 30, PROBE),
    token("glpat-", "gitlab-token", dotted, 20, PROBE),
    token("gldt-", "gitlab-token", url_safe, 20, PROBE),
    token("glrt-", "gitlab-token", url_safe, 20, PROBE),
    token("glptt-", "gitlab-token", url_safe, 20, PROBE),
    token("glcbt-", "gitlab-token", url_safe, 20, PROBE),
    token("xoxb-", "slack-token", url_safe, 20, PROBE),
    token("xoxp-", "slack-token", url_safe, 20, PROBE),
    token("xoxa-", "slack-token", url_safe, 20, PROBE),
    token("xoxr-", "slack-token", url_safe, 20, PROBE),
    token("xoxs-", "slack-token", url_safe, 20, PROBE),
    token("xoxe-", "slack-token", url_safe, 20, PROBE),
    token("xapp-", "slack-token", url_safe, 20, PROBE),
    token(
        "hooks.slack.com/services/",
        "slack-webhook",
        slack_path,
        20,
        PROBE,
    ),
    token("AIza", "google-key", url_safe, 35, 35),
    token("GOCSPX-", "google-secret", url_safe, 20, PROBE),
    token("ya29.", "google-token", dotted, 20, PROBE),
    token("sk_live_", "stripe-key", alnum, 16, PROBE),
    token("sk_test_", "stripe-key", alnum, 16, PROBE),
    token("rk_live_", "stripe-key", alnum, 16, PROBE),
    token("rk_test_", "stripe-key", alnum, 16, PROBE),
    token("whsec_", "stripe-key", alnum, 20, PROBE),
    token("sk-ant-", "anthropic-key", url_safe, 20, PROBE),
    token("sk-proj-", "openai-key", url_safe, 20, PROBE),
    token("sk-svcacct-", "openai-key", url_safe, 20, PROBE),
    token("sk-admin-", "openai-key", url_safe, 20, PROBE),
    token("sk-or-v1-", "api-key", url_safe, 20, PROBE),
    token("sk-", "api-key", alnum, 32, PROBE),
    token("npm_", "npm-token", alnum, 36, PROBE),
    token("pypi-", "pypi-token", url_safe, 50, PROBE),
    token("hf_", "huggingface-token", alnum, 30, PROBE),
    token("dop_v1_", "digitalocean-token", alnum, 60, PROBE),
    token("AGE-SECRET-KEY-1", "age-key", upper_alnum, 50, 70),
];

const fn slack_path(b: u8) -> bool {
    alnum(b) || b == b'/'
}

/// Ends of names whose value is a secret, with the kind. Compared in lower case with `-` as `_`.
const SECRET_NAMES: [(&str, &str); 14] = [
    ("password", "password"),
    ("passwd", "password"),
    ("passphrase", "password"),
    ("_pwd", "password"),
    ("secret", "secret"),
    ("token", "token"),
    ("api_key", "key"),
    ("apikey", "key"),
    ("access_key", "key"),
    ("private_key", "key"),
    ("encryption_key", "key"),
    ("signing_key", "key"),
    ("credential", "secret"),
    ("credentials", "secret"),
];

/// Values that stand for a secret without being one.
const PLACEHOLDERS: [&str; 24] = [
    "string",
    "password",
    "passwd",
    "pass",
    "secret",
    "token",
    "text",
    "null",
    "none",
    "nil",
    "true",
    "false",
    "undefined",
    "example",
    "required",
    "optional",
    "redacted",
    "hidden",
    "bearer",
    "basic",
    "number",
    "boolean",
    "unset",
    "empty",
];

const KEY_BLOCK: &str = "-----BEGIN";
const URL: &str = "://";
const JWT: &str = "eyJ";
const AUTHORIZATION: &str = "uthorization";
const BEARER: &str = "earer ";

const NAME: u8 = 1 << 7;
const OTHER: u8 = 1 << 6;

/// For each byte value, the groups of markers that have the byte at their first, second, third and fourth place. The
/// first place is the lowest byte of the number.
struct Screen([u32; 256]);

static SCREEN: Screen = Screen::new();

impl Screen {
    #[expect(
        clippy::indexing_slicing,
        reason = "runs in the compiler, where a bad index is an error"
    )]
    const fn new() -> Self {
        let mut screen = Self([0; 256]);
        let mut i = 0;
        while i < TOKENS.len() {
            screen.add(TOKENS[i].start, 1 << (i % 6), false);
            i += 1;
        }
        let others = [KEY_BLOCK, URL, JWT, AUTHORIZATION, BEARER];
        i = 0;
        while i < others.len() {
            screen.add(others[i], OTHER, false);
            i += 1;
        }
        // The last four bytes of every secret name.
        let names = [
            "word", "sswd", "rase", "_pwd", "-pwd", "cret", "oken", "_key", "-key", "ikey", "tial", "ials",
        ];
        i = 0;
        while i < names.len() {
            screen.add(names[i], NAME, true);
            i += 1;
        }
        screen
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "runs in the compiler, where a bad index is an error"
    )]
    const fn add(&mut self, marker: &str, group: u8, any_case: bool) {
        let bytes = marker.as_bytes();
        let mut place = 0;
        while place < 4 {
            let here = (group as u32) << (8 * place);
            if place < bytes.len() {
                self.0[bytes[place] as usize] |= here;
                if any_case {
                    self.0[bytes[place].to_ascii_uppercase() as usize] |= here;
                }
            } else {
                let mut b = 0;
                while b < 256 {
                    self.0[b] |= here;
                    b += 1;
                }
            }
            place += 1;
        }
    }

    /// Takes the next byte. Each byte of `seen` holds the groups whose marker fits so far, one place further than the
    /// byte below it. The highest one is about the marker that began three bytes ago.
    fn next(&self, seen: u32, byte: u8) -> u32 {
        (seen << 8 | 0xFF) & self.0.get(usize::from(byte)).copied().unwrap_or(0)
    }
}

struct Secret {
    range: Range<usize>,
    kind: &'static str,
}

struct Scan<'a> {
    text: &'a str,
    /// No `-----END` follows, so there is no need to look again.
    no_key_end: bool,
}

pub fn redact(text: &str) -> Redacted {
    let mut out = String::new();
    let mut copied = 0;
    let mut hits = 0;
    let mut scan = Scan {
        text,
        no_key_end: false,
    };
    let mut seen = 0;
    for (end, byte) in text.bytes().enumerate() {
        seen = SCREEN.next(seen, byte);
        if seen >> 24 == 0 {
            continue;
        }
        let [.., groups] = seen.to_le_bytes();
        let Some(at) = end.checked_sub(3).filter(|at| *at >= copied) else {
            continue;
        };
        let Some(secret) = scan.secret_at(at, groups) else {
            continue;
        };
        if secret.range.start < copied || secret.range.is_empty() {
            continue;
        }
        out.push_str(text.get(copied..secret.range.start).unwrap_or_default());
        out.push_str("[redacted:");
        out.push_str(secret.kind);
        out.push(']');
        copied = secret.range.end;
        hits += 1;
    }
    if hits == 0 {
        return Redacted {
            text: text.to_owned(),
            hits,
        };
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    Redacted { text: out, hits }
}

impl<'a> Scan<'a> {
    fn byte(&self, at: usize) -> Option<u8> {
        self.text.as_bytes().get(at).copied()
    }

    fn before(&self, at: usize) -> Option<u8> {
        at.checked_sub(1).and_then(|i| self.byte(i))
    }

    fn from(&self, at: usize) -> &'a str {
        self.text.get(at..).unwrap_or_default()
    }

    /// End of the run of accepted bytes that starts at `at`, at most `most` long.
    fn run(&self, at: usize, most: usize, mut accept: impl FnMut(u8) -> bool) -> usize {
        let bytes = self.text.as_bytes().get(at..).unwrap_or_default();
        at + bytes.iter().take(most).take_while(|b| accept(**b)).count()
    }

    /// End of the same run without a limit. Only for a value that is redacted, so that no byte is looked at twice.
    fn rest(&self, at: usize, accept: impl FnMut(u8) -> bool) -> usize {
        self.run(at, usize::MAX, accept)
    }

    /// A limit may cut a character in two, which then is left out.
    fn slice(&self, range: &Range<usize>) -> &'a str {
        let end = self.text.floor_char_boundary(range.end);
        self.text.get(range.start..end).unwrap_or_default()
    }

    /// Whether there is nothing but a list mark, a comment sign or a quote between the start of the line and `at`.
    fn begins_line(&self, at: usize) -> bool {
        let bytes = self.text.as_bytes().get(..at).unwrap_or_default();
        let mut before = bytes.iter().rev().take(256);
        before
            .find(|b| !b" \t-#\"'".contains(b))
            .is_none_or(|b| *b == b'\n')
    }

    fn secret_at(&mut self, at: usize, groups: u8) -> Option<Secret> {
        if groups & NAME != 0
            && let Some(secret) = self.named_value(at + 4)
        {
            return Some(secret);
        }
        if groups & OTHER != 0
            && let Some(secret) = self.other(at)
        {
            return Some(secret);
        }
        if groups & !(NAME | OTHER) != 0 {
            return self.token(at);
        }
        None
    }

    fn token(&self, at: usize) -> Option<Secret> {
        let inside_word = self.before(at).is_some_and(alnum);
        let rest = self.from(at);
        TOKENS
            .iter()
            .filter(|t| rest.starts_with(t.start))
            .find_map(|token| {
                let body = at + token.start.len();
                let end = self.run(body, PROBE, token.body);
                let fits = token.len.contains(&(end - body));
                let has_digit = has_digit(self.slice(&(body..end)));
                (!inside_word && fits && has_digit).then(|| Secret {
                    range: at..self.rest(end, token.body),
                    kind: token.kind,
                })
            })
    }

    fn other(&mut self, at: usize) -> Option<Secret> {
        let rest = self.from(at);
        if rest.starts_with(KEY_BLOCK) {
            self.key_block(at)
        } else if rest.starts_with(URL) {
            self.url_user(at + URL.len())
        } else if rest.starts_with(JWT) {
            self.jwt(at)
        } else if rest.starts_with(AUTHORIZATION) {
            self.authorization(at + AUTHORIZATION.len())
        } else if rest.starts_with(BEARER) {
            let start = at + BEARER.len();
            let accept = |b| dotted(b) || matches!(b, b'+' | b'/' | b'=' | b'~');
            let range = start..self.run(start, PROBE, accept);
            (range.len() >= 20 && has_digit(self.slice(&range))).then(|| Secret {
                range: start..self.rest(range.end, accept),
                kind: "authorization",
            })
        } else {
            None
        }
    }

    fn key_block(&mut self, at: usize) -> Option<Secret> {
        let rest = self.from(at);
        let header = rest.get(KEY_BLOCK.len()..)?.split("-----").next()?;
        if header.len() > 40 || !header.contains("PRIVATE KEY") {
            return None;
        }
        let end = if self.no_key_end {
            None
        } else {
            rest.find("-----END").and_then(|from| {
                let tail = rest.get(from + 8..)?;
                Some(at + from + 8 + tail.find("-----")? + 5)
            })
        };
        self.no_key_end |= end.is_none();
        // A block that was cut off ends with its last line of base64.
        let end = end.unwrap_or_else(|| {
            let is_key = |line: &&str| {
                let line = line.trim();
                let encoded = |b: u8| alnum(b) || matches!(b, b'+' | b'/' | b'=' | b'\\');
                !line.is_empty() && (line.starts_with(KEY_BLOCK) || line.bytes().all(encoded))
            };
            at + rest
                .split_inclusive('\n')
                .take_while(is_key)
                .map(str::len)
                .sum::<usize>()
        });
        Some(Secret {
            range: at..end,
            kind: "private-key",
        })
    }

    /// `scheme://user:password@host`. The user name stays.
    fn url_user(&self, start: usize) -> Option<Secret> {
        let stops = |b: u8| b.is_ascii_whitespace() || b"/?#@\"'<>`)\\".contains(&b);
        let end = self.rest(start, |b| !stops(b));
        if self.byte(end) != Some(b'@') {
            return None;
        }
        let user = self.slice(&(start..end));
        if let Some((name, password)) = user.split_once(':') {
            return (!is_placeholder(password)).then_some(Secret {
                range: start + name.len() + 1..end,
                kind: "url-password",
            });
        }
        let is_token = user.len() >= 20 && user.bytes().any(|b| b.is_ascii_digit());
        (is_token && !is_placeholder(user)).then_some(Secret {
            range: start..end,
            kind: "url-token",
        })
    }

    fn jwt(&self, at: usize) -> Option<Secret> {
        if self.before(at).is_some_and(url_safe) {
            return None;
        }
        // It begins where no such character stands before it, so no byte of a header is looked at twice.
        let header = self.rest(at, url_safe);
        let end = self.run(header + 1, 20, dotted);
        (header - at >= 10 && self.byte(header) == Some(b'.') && end - header > 20).then(|| Secret {
            range: at..self.rest(end, dotted),
            kind: "jwt",
        })
    }

    /// `Authorization: Bearer …` in a header, in JSON or in an assignment.
    fn authorization(&self, end: usize) -> Option<Secret> {
        let (mut start, _) = self.separator(end)?;
        start += usize::from(matches!(self.byte(start), Some(b'"' | b'\'' | b'`')));
        let word = self.run(start, 40, url_safe);
        if self.byte(word) == Some(b' ') {
            start = word + 1;
        }
        let accept = |b: u8| !b.is_ascii_whitespace() && !b"\"'`\\".contains(&b);
        let range = start..self.run(start, PROBE, accept);
        (range.len() >= 8 && !is_placeholder(self.slice(&range)) && !self.slice(&range).contains('(')).then(
            || Secret {
                range: start..self.rest(range.end, accept),
                kind: "authorization",
            },
        )
    }

    /// Start of the value behind `=`, `:` or `=>`, and whether the separator is written without spaces.
    fn separator(&self, at: usize) -> Option<(usize, bool)> {
        let spaces = |at| self.run(at, 16, |b| b == b' ' || b == b'\t');
        let name_end = at + usize::from(matches!(self.byte(at), Some(b'"' | b'\'')));
        let sign = spaces(name_end);
        let after = match (self.byte(sign), self.byte(sign + 1)) {
            (Some(b'='), Some(b'=')) | (Some(b':'), Some(b':')) => return None,
            (Some(b'='), Some(b'>')) | (Some(b':'), Some(b'=')) => sign + 2,
            (Some(b'=' | b':'), _) => sign + 1,
            _ => return None,
        };
        let value = spaces(after);
        Some((
            value,
            sign == at && value == after && self.byte(sign) == Some(b'='),
        ))
    }

    /// End of a quoted value. An assignment in a shell may have several lines, and one whose end was cut off counts up to
    /// the end of its line. The next quote ends every search, so a limit would save nothing.
    fn quoted_end(&self, start: usize, quote: u8, environment: bool) -> Option<usize> {
        let end = |escapes: bool, lines: bool| {
            let mut escaped = false;
            let at = self.rest(start, |b| {
                let inside = escaped || (b != quote && (lines || b != b'\n'));
                escaped = escapes && !escaped && b == b'\\';
                inside
            });
            (self.byte(at) == Some(quote)).then_some(at)
        };
        // A backslash is an ordinary character between single quotes of a shell.
        let escapes = !(environment && quote == b'\'');
        let closed = end(escapes, false).or_else(|| environment.then(|| end(escapes, true)).flatten());
        let closed = closed.or_else(|| escapes.then(|| end(false, false)).flatten());
        let line = || environment.then(|| self.rest(start, |b| b != b'\n'));
        closed.or_else(line)
    }

    /// `NAME=value`, `"name": "value"`, `name: value` and `--name value`.
    fn named_value(&self, end: usize) -> Option<Secret> {
        let is_name = |b: u8| alnum(b) || b == b'_' || b == b'-';
        if self
            .byte(end)
            .is_some_and(|b| is_name(b) || b == b'(' || b == b'.')
        {
            return None;
        }
        let bytes = self.text.as_bytes().get(..end)?;
        let start = end - bytes.iter().rev().take(64).take_while(|b| is_name(**b)).count();
        let name = self.text.get(start..end)?;
        let folded = name.to_ascii_lowercase().replace('-', "_");
        let (_, kind) = SECRET_NAMES.into_iter().find(|(n, _)| folded.ends_with(n))?;
        let flag = name.starts_with("--");

        let (value, tight) = match self.separator(end) {
            Some(found) => found,
            None if flag && self.byte(end) == Some(b' ') => (end + 1, true),
            None => return None,
        };
        // A shell or environment assignment. Everything behind it is the value.
        let environment = tight && (flag || !name.bytes().any(|b| b.is_ascii_lowercase()));
        if let Some(quote @ (b'"' | b'\'' | b'`')) = self.byte(value) {
            let range = value + 1..self.quoted_end(value + 1, quote, environment)?;
            let found = self.slice(&range);
            let fits = (environment && !is_small_number(found, kind)) || looks_secret(found, kind, true);
            return (fits && !is_placeholder(found)).then_some(Secret { range, kind });
        }
        let stops = |b: u8| b.is_ascii_whitespace() || b"\"'`;&|)<>,\\".contains(&b);
        let range = value..self.run(value, PROBE, |b| !stops(b));
        let found = self.slice(&range);
        let is_key = tight || matches!(self.before(start), Some(b'"' | b'\'')) || self.begins_line(start);
        let fits = if environment {
            !found.starts_with(['-', '/', '~', '.']) && !is_small_number(found, kind)
        } else {
            is_key && looks_secret(found, kind, false)
        };
        (fits && !is_placeholder(found)).then(|| Secret {
            range: value..self.rest(range.end, |b| !stops(b)),
            kind,
        })
    }
}

/// Plain words have no digit, but they are not that long either.
fn has_digit(value: &str) -> bool {
    value.bytes().any(|b| b.is_ascii_digit()) || value.len() + 4 > PROBE
}

/// Whether a value behind a secret name is more than a word of code or prose.
fn looks_secret(value: &str, kind: &str, quoted: bool) -> bool {
    let has_digit = has_digit(value);
    if value.contains([' ', '(', '[', '{']) {
        return false;
    }
    match (kind, quoted) {
        ("password", true) => value.len() >= 4,
        ("password", false) => value.len() >= 6 && has_digit && !value.contains('.'),
        (_, true) => value.len() >= 8 && (has_digit || value.len() >= 24) && !value.contains("://"),
        (_, false) => value.len() >= 12 && has_digit && !value.contains(['.', ':']),
    }
}

/// `MAX_TOKEN=4096` is a setting.
fn is_small_number(value: &str, kind: &str) -> bool {
    kind != "password" && value.len() <= 6 && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_placeholder(value: &str) -> bool {
    let folded = value.to_ascii_lowercase();
    let filler = value
        .bytes()
        .all(|b| matches!(b, b'*' | b'x' | b'X' | b'.' | b'-' | b'_'));
    let reference = value.starts_with(['$', '<', '{', '%'])
        || folded.starts_with("[redacted")
        || folded.starts_with("your")
        || folded.starts_with("process.env")
        || folded.starts_with("os.environ");
    value.is_empty() || filler || reference || PLACEHOLDERS.contains(&folded.as_str())
}
