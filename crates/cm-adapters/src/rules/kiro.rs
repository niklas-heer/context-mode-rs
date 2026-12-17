//! Kiro: `permissions.yaml`, a list of rules with a capability, patterns and an effect.

use std::path::Path;

use cm_core::Result;
use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};

use super::Origin;
use crate::files::{broken, read};

pub(super) fn rules(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let file = env.home.join(".kiro/settings/permissions.yaml");
    let Some(text) = read(&file)? else {
        return Ok(Vec::new());
    };
    let origin = Origin {
        file: &file,
        base: worktree,
    };
    let mut rules = Vec::new();
    for entry in parse(&text).map_err(|line| broken(&file, format!("line {line}")))? {
        let effect = match entry.effect.as_str() {
            // An exception cannot be expressed, so the rule becomes the weaker ask.
            "deny" if entry.exclude.is_empty() => RuleEffect::Deny,
            "deny" | "ask" => RuleEffect::Ask,
            _ => continue,
        };
        for tool in tools(&entry.capability) {
            if entry.patterns.is_empty() {
                rules.push(origin.rule(effect, tool.clone(), None));
            }
            for pattern in &entry.patterns {
                rules.push(rule(&origin, effect, &tool, pattern));
            }
        }
    }
    Ok(rules)
}

fn tools(capability: &str) -> Vec<RuleTool> {
    match capability {
        "shell" => vec![RuleTool::Shell],
        "fs_read" => vec![RuleTool::Read],
        "fs_write" => vec![RuleTool::Edit],
        "web_fetch" => vec![RuleTool::Fetch],
        "filesystem" => vec![RuleTool::Read, RuleTool::Edit],
        "all" | "builtin" => vec![RuleTool::Shell, RuleTool::Read, RuleTool::Edit, RuleTool::Fetch],
        "mcp" => vec![RuleTool::Named("mcp__*".to_owned())],
        other => vec![RuleTool::Named(other.to_owned())],
    }
}

fn rule(origin: &Origin<'_>, effect: RuleEffect, tool: &RuleTool, pattern: &str) -> UserRule {
    match tool {
        // `server/tool`, where either part may have wildcards.
        RuleTool::Named(_) => {
            let name = format!("mcp__{}", pattern.trim_start_matches('@').replacen('/', "__", 1));
            origin.rule(effect, RuleTool::Named(name), None)
        }
        RuleTool::Fetch => {
            let host = pattern
                .trim_start_matches("https://")
                .trim_start_matches("http://");
            let host = host.split('/').next().filter(|h| *h != "*");
            origin.rule(effect, RuleTool::Fetch, host.map(|h| format!("domain:{h}")))
        }
        // Braces are a choice between paths, which gitignore syntax does not have.
        RuleTool::Read | RuleTool::Edit if pattern.contains('{') => {
            let start = pattern.split('{').next().and_then(|s| s.rsplit_once('/'));
            origin.rule(
                RuleEffect::Ask,
                tool.clone(),
                start.map(|(dir, _)| format!("{}/**", path(dir))),
            )
        }
        RuleTool::Read | RuleTool::Edit => origin.rule(effect, tool.clone(), Some(path(pattern))),
        _ => origin.rule(effect, tool.clone(), Some(pattern.to_owned())),
    }
}

/// An absolute path has two slashes in our notation.
fn path(pattern: &str) -> String {
    if pattern.starts_with('/') {
        format!("/{pattern}")
    } else {
        pattern.to_owned()
    }
}

#[derive(Default)]
struct Entry {
    capability: String,
    effect: String,
    patterns: Vec<String>,
    exclude: Vec<String>,
}

/// Reads the documented shape of the file and nothing more. The error is the number of the first line that does not
/// fit, so that an unusual file is refused and not misread.
fn parse(text: &str) -> Result<Vec<Entry>, usize> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut rule_indent = None;
    let mut list = None;
    for (number, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l)) {
        let line = without_comment(line);
        let content = line.trim_start();
        let indent = line.len() - content.len();
        if content.is_empty()
            || matches!(content, "---" | "rules:" | "rules: []")
            || content.starts_with("version:")
        {
            continue;
        }
        let item = content.strip_prefix("- ").map(str::trim_start);
        let field = match (item, rule_indent) {
            (Some(field), None) => {
                rule_indent = Some(indent);
                entries.push(Entry::default());
                field
            }
            (Some(field), Some(first)) if indent == first => {
                entries.push(Entry::default());
                field
            }
            (Some(value), _) => {
                let entry = entries.last_mut().ok_or(number)?;
                let values = match list.ok_or(number)? {
                    List::Match => &mut entry.patterns,
                    List::Exclude => &mut entry.exclude,
                };
                values.push(scalar(value).ok_or(number)?);
                continue;
            }
            (None, _) => content,
        };
        let entry = entries.last_mut().ok_or(number)?;
        let (key, value) = field.split_once(':').ok_or(number)?;
        let value = value.trim();
        list = None;
        match key.trim() {
            "capability" => entry.capability = scalar(value).ok_or(number)?,
            "effect" => entry.effect = scalar(value).ok_or(number)?,
            "match" if value.is_empty() => list = Some(List::Match),
            "exclude" if value.is_empty() => list = Some(List::Exclude),
            "match" => entry.patterns = flow_list(value).ok_or(number)?,
            "exclude" => entry.exclude = flow_list(value).ok_or(number)?,
            _ => {}
        }
    }
    Ok(entries)
}

#[derive(Clone, Copy)]
enum List {
    Match,
    Exclude,
}

fn without_comment(line: &str) -> &str {
    let mut quote = None;
    let mut before = ' ';
    for (at, c) in line.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') if before.is_whitespace() => return line.get(..at).unwrap_or(line).trim_end(),
            _ => {}
        }
        before = c;
    }
    line.trim_end()
}

fn scalar(value: &str) -> Option<String> {
    let value = value.trim();
    let quoted = |q: char| value.strip_prefix(q)?.strip_suffix(q);
    if let Some(inner) = quoted('"') {
        return (!inner.contains('\\')).then(|| inner.to_owned());
    }
    if let Some(inner) = quoted('\'') {
        return Some(inner.replace("''", "'"));
    }
    // Anchors, aliases, tags, block text and nested values are not in the documented format.
    let plain = !value.is_empty() && !value.starts_with(['&', '*', '!', '|', '>', '{', '[', '"', '\'']);
    plain.then(|| value.to_owned())
}

fn flow_list(value: &str) -> Option<Vec<String>> {
    let Some(inner) = value.strip_prefix('[') else {
        return scalar(value).map(|one| vec![one]);
    };
    let inner = inner.strip_suffix(']')?;
    let mut items = Vec::new();
    let mut start = 0;
    let mut quote = None;
    for (at, c) in inner.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, ',') => {
                items.push(inner.get(start..at)?);
                start = at + 1;
            }
            _ => {}
        }
    }
    items.push(inner.get(start..)?);
    items
        .into_iter()
        .filter(|i| !i.trim().is_empty())
        .map(scalar)
        .collect()
}
