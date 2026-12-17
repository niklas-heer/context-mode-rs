//! Outputs that an agent shortened before its hook ran, and the file in which it keeps all of it (HK-6).
//!
//! The hook reads the file. Here only the agent's own tools count, so that no other tool can name a file, and only a place
//! where the agent keeps such files.

use std::path::{Component, Path, PathBuf};

use cm_core::AgentId;
use cm_core::event::{Cut, Part, ToolKind, ToolOutcome};
use serde_json::Value;

use crate::outcome::{WHOLE_FILE, WHOLE_SIZE};

pub(crate) fn find(agent: AgentId, event: &Value, kind: &ToolKind, result: &ToolOutcome) -> Option<Cut> {
    let shell = matches!(kind, ToolKind::Shell { .. });
    match agent {
        AgentId::ClaudeCode if shell => claude(event, result),
        AgentId::Pi if shell => pi(result),
        AgentId::Omp if shell => omp(result),
        AgentId::OpenCode if !matches!(kind, ToolKind::ForeignMcp { .. }) => opencode(result),
        _ => None,
    }
}

/// The first 30,000 characters. Next to the transcript `<session>.jsonl`, the file is in `<session>/tool-results`.
fn claude(event: &Value, result: &ToolOutcome) -> Option<Cut> {
    let file = Path::new(result.raw.get(WHOLE_FILE)?.as_str()?);
    let transcript = event.get("transcript_path").and_then(Value::as_str);
    let dir = transcript.map(|t| Path::new(t).with_extension("").join("tool-results"));
    let expected = dir.is_some() && file.parent() == dir.as_deref();
    let shown = result.raw.get("stdout")?.as_str()?;
    let size = result.raw.get(WHOLE_SIZE).and_then(Value::as_u64);
    Some(Cut {
        file: known(file, expected && size.is_some()),
        size,
        shown: shown.to_owned(),
        part: Part::Start,
        rest: result.text.get(shown.len()..)?.to_owned(),
    })
}

/// The last 2,000 lines or 50 KB, and then a note with the name of a temporary file.
fn pi(result: &ToolOutcome) -> Option<Cut> {
    let details = result.raw.get("details")?;
    let truncation = details.get("truncation")?;
    if truncation.get("truncated") != Some(&Value::Bool(true)) {
        return None;
    }
    let file = details
        .get("fullOutputPath")
        .and_then(Value::as_str)
        .map(Path::new);
    let name = file.and_then(Path::file_name).and_then(|n| n.to_str());
    let expected = name.is_some_and(|n| n.starts_with("pi-bash-"));
    let size = truncation.get("totalBytes").and_then(Value::as_u64);
    Some(Cut {
        file: file.and_then(|f| known(f, expected && size.is_some())),
        size,
        shown: truncation.get("content")?.as_str()?.to_owned(),
        part: Part::End,
        rest: String::new(),
    })
}

/// Names an artifact of the session and no file.
fn omp(result: &ToolOutcome) -> Option<Cut> {
    result.raw.pointer("/details/meta/truncation")?;
    Some(Cut {
        file: None,
        size: None,
        shown: String::new(),
        part: Part::End,
        rest: String::new(),
    })
}

/// The shell tool shows the end behind a note. The other tools show the start in front of one.
fn opencode(result: &ToolOutcome) -> Option<Cut> {
    const END_NOTE: &str = "\n\n<shell_metadata>";
    let name = result.raw.pointer("/metadata/outputPath")?.as_str()?;
    let file = Path::new(name);
    let text = result.text.as_str();
    let (shown, part, rest) = if let Some((_, end)) = text
        .starts_with("...output truncated...")
        .then(|| text.split_once(&format!("{name}\n\n")))
        .flatten()
    {
        let (shown, rest) = end.split_at(end.rfind(END_NOTE).unwrap_or(end.len()));
        (shown, Part::End, rest)
    } else {
        (text.rsplit_once("\n\n...")?.0, Part::Start, "")
    };
    Some(Cut {
        file: known(file, is_in(file, "tool-output")),
        size: None,
        shown: shown.to_owned(),
        part,
        rest: rest.to_owned(),
    })
}

fn is_in(file: &Path, dir: &str) -> bool {
    file.parent().is_some_and(|d| d.ends_with(dir))
}

fn known(file: &Path, expected: bool) -> Option<PathBuf> {
    let plain = file.is_absolute() && !file.components().any(|c| c == Component::ParentDir);
    (expected && plain).then(|| file.to_path_buf())
}
