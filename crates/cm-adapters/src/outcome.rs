//! Reading the text out of a native tool result, and putting other text in its place.
//!
//! Both directions walk the same places in the same order, so a replacement lands where the text came from and every
//! other field of the result stays.

use std::path::{Component, Path};

use cm_core::AgentId;
use cm_core::event::{Cut, ToolKind, ToolOutcome};
use serde_json::{Value, json};

use crate::wire::Wire;

/// Keys that hold the text of a result, best first. `content` of MCP, `llmContent` of Gemini and Qwen and `file` of
/// Claude Code hold a nested value.
const TEXT_KEYS: [&str; 8] = [
    "llmContent",
    "textResultForLlm",
    "text_result_for_llm",
    "file",
    "content",
    "output",
    "result",
    "text",
];

/// Types of content blocks and of files read by Claude Code that text cannot stand for.
const NOT_TEXT: [&str; 10] = [
    "image",
    "audio",
    "video",
    "media",
    "file",
    "pdf",
    "parts",
    "notebook",
    "resource",
    "resource_link",
];

/// Where an agent puts the exit code of a shell command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitCode {
    /// A failed command arrives marked as failed, so any other ended with 0.
    Marked,
    /// In a field, or in the first or last lines of the text.
    Written,
}

pub(crate) fn exit_code_of(agent: AgentId) -> ExitCode {
    match agent {
        AgentId::ClaudeCode | AgentId::ZCode | AgentId::Pi | AgentId::Omp => ExitCode::Marked,
        _ => ExitCode::Written,
    }
}

pub(crate) fn outcome(wire: &Wire<'_>, kind: &ToolKind, code: ExitCode) -> ToolOutcome {
    if let Some(error) = &wire.error {
        return ToolOutcome {
            text: error.clone(),
            text_only: true,
            is_error: true,
            exit_code: written_exit_code(error),
            raw: json!({ FAILURE: error }),
            cut: None,
        };
    }
    let raw = wire.result.cloned().unwrap_or_default();
    let mut parts = Vec::new();
    let text_only = collect(&raw, &mut parts);
    let text = parts.join("\n");
    let written = || match code {
        ExitCode::Marked if !wire.failed => Some(0),
        _ => written_exit_code(&text),
    };
    let exit_code = matches!(kind, ToolKind::Shell { .. })
        .then(|| field_exit_code(&raw).or_else(written))
        .flatten();
    ToolOutcome {
        is_error: wire.failed || exit_code.is_some_and(|c| c != 0),
        text,
        text_only,
        exit_code,
        cut: None,
        raw,
    }
}

/// Claude Code gives its hook the first 30,000 characters of a longer output and names the file with all of it. Only for
/// results of its own shell tool, so that no other tool can name a file.
///
/// The file is in `tool-results`, below the directory of the session's transcript.
pub(crate) fn cut(event: &Value, result: &Value) -> Option<Cut> {
    let file = Path::new(result.get(WHOLE_FILE)?.as_str()?);
    let transcript = event.get("transcript_path").and_then(Value::as_str);
    let expected = transcript.and_then(|t| Path::new(t).parent()).is_some_and(|dir| {
        dir.is_absolute()
            && file.starts_with(dir)
            && file.parent().is_some_and(|d| d.ends_with("tool-results"))
            && !file.components().any(|c| c == Component::ParentDir)
    });
    Some(Cut {
        file: expected.then(|| file.to_path_buf()),
        size: result.get(WHOLE_SIZE).and_then(Value::as_u64),
        shown: result.get("stdout")?.as_str()?.len(),
    })
}

const FAILURE: &str = "failure";
const WHOLE_FILE: &str = "persistedOutputPath";
const WHOLE_SIZE: &str = "persistedOutputSize";

/// Whether the agent reported this result through its event for failed tools.
pub(crate) fn from_failure_event(result: &ToolOutcome) -> bool {
    result.raw.get(FAILURE).is_some()
}

/// Adds the text of `value` to `parts`. False when the value also holds something that is not text.
fn collect<'a>(value: &'a Value, parts: &mut Vec<std::borrow::Cow<'a, str>>) -> bool {
    let fields = match value {
        Value::Null => return true,
        Value::String(s) => {
            parts.push(s.into());
            return true;
        }
        Value::Array(blocks) => {
            let mut only_text = true;
            for block in blocks {
                only_text &= collect(block, parts);
            }
            return only_text;
        }
        Value::Object(fields) => fields,
        other => {
            parts.push(other.to_string().into());
            return true;
        }
    };
    if fields.get("isImage") == Some(&Value::Bool(true)) {
        return false;
    }
    if let Some(Value::String(out)) = fields.get("stdout") {
        let err = fields.get("stderr").and_then(Value::as_str).unwrap_or_default();
        parts.extend(
            [out.as_str(), err]
                .into_iter()
                .filter(|s| !s.is_empty())
                .map(Into::into),
        );
        return true;
    }
    if fields
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| NOT_TEXT.contains(&t))
    {
        return false;
    }
    if let Some(inner) = TEXT_KEYS
        .iter()
        .find_map(|k| fields.get(*k).filter(|v| !v.is_null()))
    {
        return collect(inner, parts);
    }
    if let Some(names) = file_names(value) {
        parts.push(names.join("\n").into());
        return true;
    }
    if fields.contains_key("inlineData") || fields.contains_key("fileData") {
        return false;
    }
    // Unknown fields. The text is good enough to search, but nothing says where a replacement would go.
    if !fields.is_empty() {
        parts.push(value.to_string().into());
    }
    fields.is_empty()
}

fn file_names(value: &Value) -> Option<Vec<&str>> {
    value
        .get("filenames")?
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect()
}

/// `raw` with `text` in place of its text. Only for results that are text as a whole.
pub(crate) fn with_text(raw: &Value, text: &str) -> Value {
    let mut out = raw.clone();
    put(&mut out, text);
    out
}

fn put(value: &mut Value, text: &str) {
    let fields = match value {
        Value::Object(fields) => fields,
        Value::Array(blocks) => {
            blocks.truncate(1);
            match blocks.first_mut() {
                Some(first) => put(first, text),
                None => blocks.push(json!({"type": "text", "text": text})),
            }
            return;
        }
        other => {
            *other = text.into();
            return;
        }
    };
    if fields.get("stdout").is_some_and(Value::is_string) {
        fields.insert("stdout".to_owned(), text.into());
        if fields.contains_key("stderr") {
            fields.insert("stderr".to_owned(), "".into());
        }
        // With these, Claude Code shows its own note about a file and only the start of our text.
        fields.remove(WHOLE_FILE);
        fields.remove(WHOLE_SIZE);
        return;
    }
    if let Some(key) = TEXT_KEYS
        .iter()
        .find(|k| fields.get(**k).is_some_and(|v| !v.is_null()))
    {
        if let Some(inner) = fields.get_mut(*key) {
            put(inner, text);
        }
        return;
    }
    if let Some(names) = fields.get_mut("filenames") {
        *names = json!([text]);
        return;
    }
    *value = text.into();
}

fn field_exit_code(raw: &Value) -> Option<i32> {
    let places = [Some(raw), raw.get("metadata"), raw.get("details")];
    let keys = ["exitCode", "exit_code", "exit"];
    let found = places
        .into_iter()
        .flatten()
        .find_map(|p| keys.iter().find_map(|k| p.get(*k)?.as_i64()));
    found
        .and_then(|n| i32::try_from(n).ok())
        .or_else(|| exit_status(raw))
}

/// Kiro: `result[0].exit_status`, as `"2"` or `"exit status: 2"`.
fn exit_status(raw: &Value) -> Option<i32> {
    let status = raw.get("result")?.get(0)?.get("exit_status")?.as_str()?;
    status.rsplit([' ', ':']).next()?.parse().ok()
}

/// Agents without a field for it write the code in the first or last lines: `Exit code 2`, `Exit Code: 2`,
/// `Command exited with code 2`, `<exited with exit code 2>`.
fn written_exit_code(text: &str) -> Option<i32> {
    let lines = text.lines().next().into_iter().chain(text.lines().rev().take(3));
    lines.filter(|l| l.len() < 120).find_map(|line| {
        let line = line.to_ascii_lowercase();
        let (_, rest) = line
            .split_once("exit code")
            .or_else(|| line.split_once("exited with code"))?;
        let rest = rest.trim_start_matches([':', ' ']);
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '-')
            .unwrap_or(rest.len());
        rest.get(..end)?.parse().ok()
    })
}
