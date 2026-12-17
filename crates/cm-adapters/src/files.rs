//! Reading the agents' own files. Missing is `None`, unreadable is an error that names the file.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use cm_core::{Error, Result};
use serde_json::Value;

pub(crate) fn read(path: &Path) -> Result<Option<String>> {
    match cm_core::files::read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(broken(path, e)),
    }
}

pub(crate) fn broken(path: &Path, problem: impl std::fmt::Display) -> Error {
    let path = path.display();
    Error::invalid(format!(
        "the rules in {path} cannot be read ({problem}). Fix the file"
    ))
}

/// JSON with comments and trailing commas, which most agents accept in their settings.
pub(crate) fn read_json(path: &Path) -> Result<Option<Value>> {
    let Some(text) = read(path)? else {
        return Ok(None);
    };
    let plain = strip_comments(&text);
    if plain.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&plain)
        .map(Some)
        .map_err(|e| broken(path, e))
}

/// Files in `dir` with this extension, by name.
pub(crate) fn list(dir: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(Vec::new()),
        Err(e) => return Err(broken(dir, e)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| broken(dir, e))?.path();
        if path.extension().is_some_and(|e| e == extension) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Comments become spaces, so error positions stay right. A comma before a closing bracket is dropped.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    // Where a comma was written that only white space has followed.
    let mut comma = None;
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('"', _) => {
                comma = None;
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                let mut last = ' ';
                for c in chars.by_ref().skip(1) {
                    if c == '\n' {
                        out.push(c);
                    }
                    if (last, c) == ('*', '/') {
                        break;
                    }
                    last = c;
                }
            }
            (',', _) => {
                comma = Some(out.len());
                out.push(c);
            }
            (']' | '}', _) => {
                if let Some(at) = comma.take() {
                    out.replace_range(at..=at, " ");
                }
                out.push(c);
            }
            _ => {
                if !c.is_whitespace() {
                    comma = None;
                }
                out.push(c);
            }
        }
    }
    out
}

/// The fields of a Markdown file's front matter. A value is a list when it is written as one, or with commas.
pub(crate) fn front_matter(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return fields;
    }
    let clean = |s: &str| s.trim().trim_matches(['"', '\'']).to_owned();
    let mut key = String::new();
    for line in lines.take_while(|l| l.trim_end() != "---") {
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            fields.entry(key.clone()).or_default().push(clean(item));
        } else if !line.starts_with([' ', '\t', '#'])
            && let Some((name, value)) = line.split_once(':')
        {
            name.trim().clone_into(&mut key);
            let value = value.trim();
            let value = value
                .strip_prefix('[')
                .and_then(|v| v.strip_suffix(']'))
                .unwrap_or(value);
            let items = value.split(',').map(clean).filter(|v| !v.is_empty());
            fields.insert(key.clone(), items.collect());
        }
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_trailing_commas_are_accepted_but_strings_stay() {
        let text = "\u{feff}{ // note\n \"a\": \"x // y, ]\", /* b\n */ \"c\": [1, 2, /* z */ ],\n}";
        let value: Value = serde_json::from_str(&strip_comments(text)).unwrap();
        assert_eq!(value, serde_json::json!({"a": "x // y, ]", "c": [1, 2]}));
    }

    #[test]
    fn front_matter_lists_have_three_spellings() {
        let text = "---\nname: a\ntools: Read, Grep\nx: [\"b\", c]\ny:\n  - d\n  - e\n---\ntools: no\n";
        let fields = front_matter(text);
        assert_eq!(fields["tools"], ["Read", "Grep"]);
        assert_eq!(fields["x"], ["b", "c"]);
        assert_eq!(fields["y"], ["d", "e"]);
        assert!(front_matter("tools: Read\n").is_empty());
    }
}
