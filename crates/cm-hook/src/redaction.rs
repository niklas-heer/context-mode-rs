//! Secrets leave the event before the policy, the journal or the store sees it (HK-12).

use cm_core::event::{Cut, ToolCall, ToolKind, ToolOutcome};
use cm_core::policy::Gate;
use serde_json::Value;

pub(crate) fn text(gate: &(impl Gate + ?Sized), text: &str) -> String {
    gate.redact(text).text
}

pub(crate) fn call(gate: &(impl Gate + ?Sized), call: &ToolCall) -> ToolCall {
    let clean = |s: &String| text(gate, s);
    let maybe = |s: &Option<String>| s.as_ref().map(clean);
    let kind = match &call.kind {
        ToolKind::Shell { command, description } => ToolKind::Shell {
            command: clean(command),
            description: maybe(description),
        },
        ToolKind::Read { path, bounded } => ToolKind::Read {
            path: clean(path),
            bounded: *bounded,
        },
        ToolKind::Search { pattern, path } => ToolKind::Search {
            pattern: clean(pattern),
            path: maybe(path),
        },
        ToolKind::Fetch { url } => ToolKind::Fetch { url: clean(url) },
        ToolKind::Edit { paths } => ToolKind::Edit {
            paths: paths.iter().map(clean).collect(),
        },
        same => same.clone(),
    };
    ToolCall {
        host_name: call.host_name.clone(),
        kind,
        input: value(gate, &call.input),
    }
}

/// The native result stays only for questions, where the journal needs the structure of the answer.
pub(crate) fn outcome(gate: &(impl Gate + ?Sized), kind: &ToolKind, result: &ToolOutcome) -> ToolOutcome {
    ToolOutcome {
        text: text(gate, &result.text),
        raw: match kind {
            ToolKind::Question => value(gate, &result.raw),
            _ => Value::Null,
        },
        text_only: result.text_only,
        is_error: result.is_error,
        exit_code: result.exit_code,
        // The text in it is not redacted, and nothing needs it any more.
        cut: result.cut.as_ref().map(|cut| {
            Box::new(Cut {
                shown: String::new(),
                rest: String::new(),
                file: cut.file.clone(),
                ..**cut
            })
        }),
    }
}

fn value(gate: &(impl Gate + ?Sized), input: &Value) -> Value {
    match input {
        Value::String(s) => text(gate, s).into(),
        Value::Array(items) => items.iter().map(|v| value(gate, v)).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, v)| (name.clone(), value(gate, v)))
            .collect(),
        other => other.clone(),
    }
}
