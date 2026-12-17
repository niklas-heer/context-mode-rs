//! JSON: chunks follow the structure and carry the JSON path as title.

use std::fmt::Write as _;

use super::{Pieces, TARGET};

/// Values below this depth are not taken apart.
const DEPTH_MAX: usize = 16;
/// Longest list of keys in a title.
const KEYS_MAX: usize = 120;

/// One member of an object or array.
struct Child<'a> {
    /// Where the key or, in an array, the value starts.
    start: usize,
    value: usize,
    end: usize,
    key: Option<&'a str>,
}

/// `false` when the text is not JSON or JSON lines. Nothing was added then.
pub fn chunk(out: &mut Pieces<'_>) -> bool {
    let Some(values) = documents(out.text) else {
        return false;
    };
    match values.as_slice() {
        [] => return false,
        [only] => node(out, only.value, only.end, "$", 0),
        many => group(out, many, "$", 0),
    }
    // Space after the last value belongs to the last chunk.
    let end = out.text.len();
    let title = out
        .list
        .pop()
        .inspect(|last| out.done = last.start)
        .and_then(|last| last.title);
    out.close(end, title.as_deref());
    true
}

/// The top-level values: one document, or one per line.
fn documents(text: &str) -> Option<Vec<Child<'_>>> {
    let b = text.as_bytes();
    let mut values = Vec::new();
    let mut at = space(b, 0);
    while at < b.len() {
        let end = value_end(b, at)?;
        values.push(Child {
            start: at,
            value: at,
            end,
            key: None,
        });
        at = space(b, end);
    }
    Some(values)
}

/// Add the value at `start..end`. Text before `start` that is still open joins the first chunk.
fn node(out: &mut Pieces<'_>, start: usize, end: usize, path: &str, depth: usize) {
    let children = children(out.text, start, end).filter(|c| !c.is_empty());
    match children {
        // A small object is one chunk, but its title still names the members.
        Some(children) if depth < DEPTH_MAX && (depth == 0 || end - start > TARGET) => {
            group(out, &children, path, depth);
        }
        _ => out.close(end, Some(path)),
    }
}

fn group(out: &mut Pieces<'_>, children: &[Child<'_>], path: &str, depth: usize) {
    let mut first = 0;
    for (i, child) in children.iter().enumerate() {
        let large = child.end - child.start > TARGET;
        let open = children.get(first).map_or(child.start, |c| c.start);
        if i > first && (large || child.end - open > TARGET) {
            out.close(child.start, Some(&title(path, children, first, i)));
            first = i;
        }
        if large {
            node(
                out,
                child.value,
                child.end,
                &title(path, children, i, i + 1),
                depth + 1,
            );
            first = i + 1;
        }
    }
    if let Some(last) = children.last().filter(|_| first < children.len()) {
        out.close(last.end, Some(&title(path, children, first, children.len())));
    }
}

/// Path of the members `from..to`.
fn title(path: &str, children: &[Child<'_>], from: usize, to: usize) -> String {
    let members = children.get(from..to).unwrap_or_default();
    let mut out = path.to_owned();
    match members {
        [Child { key: Some(key), .. }] if is_plain(key) => {
            let _ = write!(out, ".{key}");
        }
        [Child { key: Some(key), .. }] => {
            let _ = write!(out, "[\"{key}\"]");
        }
        [Child { key: None, .. }] => {
            let _ = write!(out, "[{from}]");
        }
        [Child { key: None, .. }, ..] => {
            let _ = write!(out, "[{from}-{}]", to - 1);
        }
        _ => {
            out.push_str(".{");
            let open = out.len();
            for key in members.iter().filter_map(|m| m.key) {
                if out.len() > open {
                    out.push_str(", ");
                }
                if out.len() - open + key.len() > KEYS_MAX {
                    out.push('…');
                    break;
                }
                out.push_str(key);
            }
            out.push('}');
        }
    }
    out
}

fn is_plain(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '-')
}

/// Members of the container at `start..end`. `None` for a scalar. `end` comes from [`value_end`], so the brackets
/// match, but commas and colons are checked only here.
fn children(text: &str, start: usize, end: usize) -> Option<Vec<Child<'_>>> {
    let b = text.as_bytes();
    let object = match b.get(start)? {
        b'{' => true,
        b'[' => false,
        _ => return None,
    };
    let mut out = Vec::new();
    let mut at = space(b, start + 1);
    while at < end - 1 {
        let member = at;
        let mut key = None;
        if object {
            let key_end = string_end(b, at)?;
            key = text.get(at + 1..key_end - 1);
            at = space(b, key_end);
            if b.get(at) != Some(&b':') {
                return None;
            }
            at = space(b, at + 1);
        }
        let value = at;
        let done = value_end(b, value)?;
        out.push(Child {
            start: member,
            value,
            end: done,
            key,
        });
        at = space(b, done);
        match b.get(at) {
            Some(b',') => at = space(b, at + 1),
            _ if at == end - 1 => {}
            _ => return None,
        }
    }
    Some(out)
}

fn space(b: &[u8], mut at: usize) -> usize {
    while b.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

/// End of the value at `at`, found without recursion so that deep nesting is harmless.
fn value_end(b: &[u8], mut at: usize) -> Option<usize> {
    let mut open = Vec::new();
    loop {
        match *b.get(at)? {
            b'"' => at = string_end(b, at)?,
            b'{' => {
                open.push(b'}');
                at += 1;
            }
            b'[' => {
                open.push(b']');
                at += 1;
            }
            c @ (b'}' | b']') => {
                if open.pop() != Some(c) {
                    return None;
                }
                at += 1;
            }
            b',' | b':' if !open.is_empty() => {
                at += 1;
                continue;
            }
            c if c.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            _ => at = literal_end(b, at)?,
        }
        if open.is_empty() {
            return Some(at);
        }
    }
}

fn string_end(b: &[u8], at: usize) -> Option<usize> {
    if b.get(at) != Some(&b'"') {
        return None;
    }
    let mut at = at + 1;
    loop {
        match *b.get(at)? {
            b'"' => return Some(at + 1),
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
}

/// `true`, `false`, `null` or a number.
fn literal_end(b: &[u8], at: usize) -> Option<usize> {
    let rest = b.get(at..)?;
    let word = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.');
    let len = rest.iter().take_while(|c| word(c)).count();
    let text = rest.get(..len)?;
    let number = text.first().is_some_and(|c| *c == b'-' || c.is_ascii_digit());
    (number || matches!(text, b"true" | b"false" | b"null")).then_some(at + len)
}
