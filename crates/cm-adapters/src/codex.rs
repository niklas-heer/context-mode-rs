//! What Codex leaves out of its hook for a finished shell command: the exit code and, for a long output, its middle.
//! Codex writes both into the transcript of the session before it starts the hook.
//!
//! The transcript is no public format. Without a line that fits, the event stays as it is.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;

use cm_core::event::ToolOutcome;
use serde_json::Value;

/// The line is one of the last ones. One with a long output needs a second look.
const TAILS: [u64; 2] = [256 * 1_024, 16 * 1_048_576];

pub(crate) fn complete(event: &Value, outcome: &mut ToolOutcome) {
    let field = |key: &str| event.get(key).and_then(Value::as_str);
    let (Some(transcript), Some(call)) = (field("transcript_path"), field("tool_use_id")) else {
        return;
    };
    let Some(item) = TAILS
        .iter()
        .find_map(|max| finished(Path::new(transcript), call, *max))
    else {
        return;
    };
    let code = item.get("exit_code").and_then(Value::as_i64);
    if let Some(code) = code.and_then(|c| i32::try_from(c).ok()) {
        outcome.exit_code = Some(code);
        outcome.is_error = code != 0;
    }
    if let Some(whole) = item.get("aggregated_output").and_then(Value::as_str)
        && !whole.is_empty()
    {
        whole.clone_into(&mut outcome.text);
    }
}

/// The record of a finished command in the last `max` bytes.
fn finished(transcript: &Path, call: &str, max: u64) -> Option<Value> {
    let about = std::fs::metadata(transcript)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    let mut file = File::open(transcript).ok()?;
    file.seek(SeekFrom::Start(about.len().saturating_sub(max))).ok()?;
    let mut tail = Vec::new();
    file.take(max).read_to_end(&mut tail).ok()?;
    tail.rsplit(|b| *b == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .filter(|line| line.contains("CommandExecution") && line.contains(call))
        .find_map(|line| {
            let mut line: Value = serde_json::from_str(line).ok()?;
            let item = line.pointer_mut("/payload/item")?.take();
            let fits = item.get("type")? == "CommandExecution" && item.get("id")? == call;
            fits.then_some(item)
        })
}
