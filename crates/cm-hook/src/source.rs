//! What a stored result is called, how it is cut, and how to look into it.

use cm_core::consts::SNIPPET_MAX;
use cm_core::event::{ToolCall, ToolKind, ToolOutcome};
use cm_core::project::Project;
use cm_core::store::{Format, NewSource, Origin};
use cm_core::text::{first_line, prefix, sha256_hex};
use serde_json::Value;

const LABEL_MAX: usize = 120;

pub(crate) fn of_result(project: &Project, call: &ToolCall, result: &ToolOutcome) -> NewSource {
    let subject = subject(project, call);
    let whole = subject.len() <= LABEL_MAX && !subject.contains('\n');
    let bounded = matches!(call.kind, ToolKind::Read { bounded: true, .. });
    let label = format!("{}: {}", call.host_name, prefix(first_line(&subject), LABEL_MAX));
    NewSource {
        label: label.trim_end_matches([':', ' ']).to_owned(),
        text: result.text.clone(),
        format: format(&call.kind, &result.text),
        origin: Origin::HostTool,
        // A cut label or a part of a file can name several results. Those must not retire each other.
        replace_label: whole && !bounded,
        index_now: false,
        key: Some(key(call)),
    }
}

/// The part of the call that people recognise.
fn subject(project: &Project, call: &ToolCall) -> String {
    match &call.kind {
        ToolKind::Shell { command, .. } => command.trim().to_owned(),
        ToolKind::Read { path, .. } => project.display_path(&project.cwd.join(path)),
        ToolKind::Search {
            pattern,
            path: Some(path),
        } => format!("{pattern} in {path}"),
        ToolKind::Search { pattern, path: None } => pattern.clone(),
        ToolKind::Fetch { url } => url.clone(),
        _ if call.input.is_null() => String::new(),
        _ => call.input.to_string(),
    }
}

/// The same command or file has the same key in every call, so that a lost bet is recognised (HK-7).
pub(crate) fn key(call: &ToolCall) -> String {
    let key = match &call.kind {
        ToolKind::Shell { command, .. } => format!("shell:{}", command.trim()),
        ToolKind::Read { path, .. } => format!("read:{path}"),
        ToolKind::Fetch { url } => format!("fetch:{url}"),
        _ => format!("{}:{}", call.host_name, call.input),
    };
    if key.len() <= 256 {
        key
    } else {
        sha256_hex(key.as_bytes())
    }
}

pub(crate) fn format(kind: &ToolKind, text: &str) -> Format {
    if let ToolKind::Read { path, .. } = kind {
        let name = path.rsplit('/').next().unwrap_or_default();
        return match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("md" | "markdown" | "mdx") => Format::Markdown,
            Some("json") => Format::Json,
            None | Some("txt" | "log" | "csv" | "tsv" | "lock" | "out") => Format::Text,
            Some(_) => Format::Code,
        };
    }
    if looks_like_json(text) {
        Format::Json
    } else if matches!(kind, ToolKind::Fetch { .. }) {
        Format::Markdown
    } else {
        Format::Text
    }
}

/// Judged by both ends, because parsing a large result takes longer than the hook may.
fn looks_like_json(text: &str) -> bool {
    let text = text.trim();
    let second = text.get(1..).and_then(|rest| rest.trim_start().chars().next());
    match (text.chars().next(), text.chars().next_back(), second) {
        (Some('{'), Some('}'), Some(c)) => c == '"',
        (Some('['), Some(']'), Some(c)) => "{[\"".contains(c),
        _ => false,
    }
}

/// Words that the interesting part of the result probably contains.
pub(crate) fn query(call: &ToolCall) -> String {
    let words = match &call.kind {
        // The words of the command are not those of its output.
        ToolKind::Shell { description, .. } => {
            format!(
                "error failed warning {}",
                description.as_deref().unwrap_or_default()
            )
        }
        ToolKind::Read { path, .. } => path.rsplit('/').next().unwrap_or_default().to_owned(),
        ToolKind::Search { pattern, .. } => pattern.clone(),
        ToolKind::Fetch { url } => url.clone(),
        _ => strings(&call.input).join(" "),
    };
    let mut plain = String::new();
    for word in words
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() > 2)
    {
        if plain.len() + word.len() > SNIPPET_MAX {
            break;
        }
        if !plain.split(' ').any(|seen| seen == word) {
            if !plain.is_empty() {
                plain.push(' ');
            }
            plain.push_str(word);
        }
    }
    plain
}

fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(s) => vec![s],
        Value::Array(items) => items.iter().flat_map(strings).collect(),
        Value::Object(fields) => fields.values().flat_map(strings).collect(),
        _ => Vec::new(),
    }
}

/// Files that agents load as instructions, wherever they are.
pub(crate) fn is_instruction_name(path: &str) -> bool {
    const NAMES: [&str; 8] = [
        "CLAUDE.md",
        "CLAUDE.local.md",
        "AGENTS.md",
        "GEMINI.md",
        "QWEN.md",
        "SKILL.md",
        "copilot-instructions.md",
        ".cursorrules",
    ];
    let name = path.rsplit('/').next().unwrap_or_default();
    NAMES.contains(&name) || name.ends_with(".instructions.md") || name.ends_with(".prompt.md")
}
