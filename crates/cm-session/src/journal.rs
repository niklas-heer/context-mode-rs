//! Journal rows for hook events (HK-10, HK-10b).
//!
//! Rows hold whole texts and whole lines. The pipeline redacts them afterwards, and a secret that was cut in half
//! would not be recognized.

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use cm_core::agent::AgentProfile;
use cm_core::event::{HookEvent, Payload, ToolCall, ToolKind, ToolOutcome};
use cm_core::store::{Event, EventKind, NewEvent};
use cm_core::text::first_line;
use serde_json::Value;

use crate::question::{self, Question};

/// Longer strings of a tool input only count by their length in a key.
const KEY_STRING_MAX: usize = 256;
/// Longer output lines are not repeated in the row of a failed command.
const REASON_MAX: usize = 400;

/// Elements in which hosts wrap text that the user did not type.
const ENVELOPES: [&str; 17] = [
    "task-notification",
    "system-reminder",
    "system-notification",
    "teammate-message",
    "agent-message",
    "cross-session-message",
    "subagent_notification",
    "local-command-caveat",
    "local-command-stdout",
    "local-command-stderr",
    "bash-stdout",
    "bash-stderr",
    "ide_opened_file",
    "ide_selection",
    "environment_context",
    "user_instructions",
    "turn_aborted",
];

/// First words of other messages that hosts write in the place of the user.
const HOST_OPENINGS: [&str; 4] = [
    "This session is being continued from a previous conversation",
    "[Request interrupted by user",
    "# AGENTS.md instructions for ",
    "[SYSTEM NOTIFICATION",
];

/// Journal rows for one hook event (HK-10). `last_question` is the open question of the session, if any. Text is
/// not redacted yet; the pipeline does that.
///
/// A question that the user answers later gives a `question` row, and an answered one a `decision` row. Read-only
/// tools of our own give none.
pub fn journal_rows(
    _agent: &AgentProfile,
    event: &HookEvent,
    last_question: Option<&Event>,
) -> Vec<NewEvent> {
    match &event.payload {
        Payload::Prompt { text } if event.subagent.is_none() => prompt_rows(text, last_question),
        Payload::PreTool { call } if call.kind == ToolKind::Question => question::questions(&call.input)
            .iter()
            .filter_map(|q| question_row(call, q))
            .collect(),
        Payload::PostTool { call, result } => tool_rows(&event.cwd, call, result),
        _ => Vec::new(),
    }
}

/// Whether the agent wrote this prompt itself, for example a notice that a task ended (HK-10b).
pub fn is_agent_prompt(text: &str) -> bool {
    !text.trim().is_empty() && typed_part(text).is_empty()
}

/// The row that closes an earlier error of the same tool and input (CS-3), for a tool call that succeeded.
///
/// Commands and edits leave a row in any case, and for them this is `None`. Other calls are too many to journal, so
/// write this row only when the session has an open error with its key.
pub fn resolving_row(event: &HookEvent) -> Option<NewEvent> {
    let Payload::PostTool { call, result } = &event.payload else {
        return None;
    };
    let is_other = !matches!(
        call.kind,
        ToolKind::Shell { .. } | ToolKind::Edit { .. } | ToolKind::Own { .. } | ToolKind::Question
    );
    (is_other && !result.is_error).then(|| NewEvent {
        kind: EventKind::ToolError,
        key: tool_key(call),
        body: format!("{} succeeded", describe(call)),
        ok: true,
        exit_code: None,
        tool: Some(call.host_name.clone()),
    })
}

/// What is left of a prompt without the envelopes around it.
fn typed_part(text: &str) -> &str {
    let mut rest = text.trim();
    loop {
        let before = rest.len();
        for name in ENVELOPES {
            rest = strip_envelope(rest, name);
        }
        if rest.len() == before {
            break;
        }
    }
    if HOST_OPENINGS.iter().any(|opening| rest.starts_with(opening)) {
        ""
    } else {
        rest
    }
}

/// Removes `<name …>…</name>` from the start and from the end.
fn strip_envelope<'a>(text: &'a str, name: &str) -> &'a str {
    let close = format!("</{name}>");
    let opens = |text: &str| {
        text.strip_prefix('<')
            .and_then(|t| t.strip_prefix(name))
            .is_some_and(|t| t.starts_with(['>', ' ', '\n']))
    };
    let mut rest = text;
    if opens(rest) {
        rest = match rest.split_once(&close) {
            Some((_, after)) => after.trim_start(),
            None => "",
        };
    }
    if let Some(inner) = rest.strip_suffix(&close)
        && let Some(start) = inner.rfind(&format!("<{name}"))
        && inner.get(start..).is_some_and(opens)
    {
        rest = inner.get(..start).unwrap_or_default().trim_end();
    }
    rest
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn prompt_rows(text: &str, last_question: Option<&Event>) -> Vec<NewEvent> {
    let typed = typed_part(text);
    if typed.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![NewEvent {
        kind: EventKind::Prompt,
        key: collapse(typed),
        body: typed.to_owned(),
        ok: true,
        exit_code: None,
        tool: None,
    }];
    if let Some(open) = last_question.filter(|e| e.kind == EventKind::Question) {
        let options: Vec<String> = serde_json::from_str(&open.body).unwrap_or_default();
        if let Some(option) = question::same_option(typed, &options) {
            rows.push(decision_row(&open.key, option, open.tool.clone()));
        }
    }
    rows
}

fn decision_row(question: &str, answer: &str, tool: Option<String>) -> NewEvent {
    NewEvent {
        kind: EventKind::Decision,
        key: collapse(question),
        body: format!("{question} → {answer}"),
        ok: true,
        exit_code: None,
        tool,
    }
}

/// `None` without options, because no later prompt can repeat one.
fn question_row(call: &ToolCall, question: &Question) -> Option<NewEvent> {
    (!question.options.is_empty()).then(|| NewEvent {
        kind: EventKind::Question,
        key: question.text.clone(),
        body: Value::from(question.options.clone()).to_string(),
        ok: true,
        exit_code: None,
        tool: Some(call.host_name.clone()),
    })
}

fn tool_rows(cwd: &Path, call: &ToolCall, result: &ToolOutcome) -> Vec<NewEvent> {
    let tool = Some(call.host_name.clone());
    match &call.kind {
        ToolKind::Shell { command, .. } => {
            command_row(command, result.exit_code, result.is_error, &result.text, tool)
                .into_iter()
                .collect()
        }
        ToolKind::Own { tool: name } if name == "ctx_execute" => own_run(call, result).into_iter().collect(),
        ToolKind::Own { .. } => Vec::new(),
        ToolKind::Question => {
            let questions = question::questions(&call.input);
            let answers = if result.is_error {
                vec![None; questions.len()]
            } else {
                question::answers(&questions, &result.raw, &result.text)
            };
            questions
                .iter()
                .zip(answers)
                .filter_map(|(q, answer)| match answer {
                    Some(answer) => Some(decision_row(&q.text, &answer, tool.clone())),
                    None => question_row(call, q),
                })
                .collect()
        }
        ToolKind::Edit { paths } if !paths.is_empty() => paths
            .iter()
            .map(|path| {
                let (key, shown) = located(cwd, path);
                let failed = result.is_error;
                NewEvent {
                    kind: if failed {
                        EventKind::ToolError
                    } else {
                        EventKind::Edit
                    },
                    body: if failed {
                        format!("{} {shown}: {}", call.host_name, result.text.trim())
                    } else {
                        shown
                    },
                    key,
                    ok: !failed,
                    exit_code: None,
                    tool: tool.clone(),
                }
            })
            .collect(),
        _ if result.is_error => vec![NewEvent {
            kind: EventKind::ToolError,
            key: tool_key(call),
            body: format!("{}: {}", describe(call), result.text.trim()),
            ok: false,
            exit_code: result.exit_code,
            tool,
        }],
        _ => Vec::new(),
    }
}

fn command_row(
    command: &str,
    exit_code: Option<i32>,
    is_error: bool,
    output: &str,
    tool: Option<String>,
) -> Option<NewEvent> {
    let key = collapse(command);
    if key.is_empty() {
        return None;
    }
    let ok = match exit_code {
        // `grep`, `diff -q` and `test` answer "no" this way.
        Some(1) => output.trim().is_empty(),
        Some(code) => code == 0,
        None => !is_error,
    };
    let reason = if ok { None } else { reason(output) };
    let command = command.trim();
    Some(NewEvent {
        kind: EventKind::Command,
        key,
        body: reason.map_or_else(|| command.to_owned(), |line| format!("{command}\n=> {line}")),
        ok,
        exit_code,
        tool,
    })
}

/// The line of a failed run that says most: the first one that names an error, else the last one.
fn reason(output: &str) -> Option<&str> {
    let lines = || output.lines().map(str::trim).filter(|l| !l.is_empty());
    lines()
        .find(|line| {
            let line = line.to_ascii_lowercase();
            ["error", "fatal", "panicked", "not found", "denied"]
                .iter()
                .any(|word| line.contains(word))
        })
        .or_else(|| lines().next_back())
        .filter(|line| line.len() <= REASON_MAX)
}

/// A run of our own tool, from the first line of its reply: `exit <code> · …`.
fn own_run(call: &ToolCall, result: &ToolOutcome) -> Option<NewEvent> {
    let code = call.input.get("code")?.as_str()?;
    let (head, output) = result.text.split_once('\n').unwrap_or((&result.text, ""));
    let exit = first_line(head)
        .strip_prefix("exit ")?
        .split(' ')
        .next()?
        .parse()
        .ok()?;
    command_row(
        code,
        Some(exit),
        result.is_error,
        output,
        Some(call.host_name.clone()),
    )
}

/// An absolute path without `.` and `..` as the key, and the path to show: relative when it is below `cwd`.
fn located(cwd: &Path, path: &str) -> (String, String) {
    let mut full = PathBuf::new();
    for part in cwd.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                full.pop();
            }
            part => full.push(part),
        }
    }
    let shown = full.strip_prefix(cwd).ok().filter(|p| !p.as_os_str().is_empty());
    (
        full.display().to_string(),
        shown.unwrap_or(&full).display().to_string(),
    )
}

fn tool_key(call: &ToolCall) -> String {
    let mut key = format!("{} ", call.host_name);
    canonical(&call.input, &mut key);
    key
}

/// Compact JSON with sorted keys, so that equal inputs give equal text.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(name, _)| *name);
            out.push('{');
            for (i, (name, value)) in fields.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(name.as_str()).to_string());
                out.push(':');
                canonical(value, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        Value::String(text) if text.len() > KEY_STRING_MAX => {
            let _ = write!(out, "({} B)", text.len());
        }
        value => out.push_str(&value.to_string()),
    }
}

/// The tool and what it was called with, for a reader.
fn describe(call: &ToolCall) -> String {
    let name = &call.host_name;
    match &call.kind {
        ToolKind::Read { path, .. } => format!("{name} {path}"),
        ToolKind::Search { pattern, path } => match path {
            Some(path) => format!("{name} {pattern} in {path}"),
            None => format!("{name} {pattern}"),
        },
        ToolKind::Fetch { url } => format!("{name} {url}"),
        _ => {
            let mut text = format!("{name} ");
            canonical(&call.input, &mut text);
            text
        }
    }
}
