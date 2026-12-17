//! Questions that an agent asks through its own tool, and the user's answers.
//!
//! Each agent has its own shape. The public ones read here:
//!
//! | Agent | Input | Result |
//! |---|---|---|
//! | Claude Code, ZCode | `questions[].{question, header, options[].label}` | `answers: {<question>: <label>}` |
//! | Codex | `questions[].{id, question, options[].label}` | `answers: {<id>: {answers: [<label>]}}` |
//! | Gemini CLI, Qwen Code | `questions[].{question, header, options[].label}` | `answers: {"<index>": <label>}` |
//! | OpenCode | `questions[].{question, header, options[].label}` | `metadata.answers: [[<label>]]`, text `"<question>"="<label>"` |
//! | VS Code | `questions[].{header, question, options[].label}` | `answers: {<header>: {selected: [<label>], freeText}}` |
//! | Copilot CLI | `{question, choices: [<label>]}` | text `User selected: <label>` |
//! | Pi, OMP | `{question, options}` or `questions[].{id, …}` | `details.{selectedOptions, customInput}` or `details.results[]` |
//!
//! Anything else gives no answer, and then no decision is recorded.

use serde_json::Value;

/// Fields that may wrap the answers in a result.
const WRAPPERS: [&str; 10] = [
    "structuredContent",
    "structured_content",
    "details",
    "metadata",
    "results",
    "result",
    "output",
    "content",
    "text",
    "data",
];
/// Fields that hold the choice of one question.
const CHOICE: [&str; 6] = [
    "answers",
    "answer",
    "selectedOptions",
    "selected",
    "label",
    "value",
];
/// Fields that hold text the user typed.
const TYPED: [&str; 3] = ["freeText", "customInput", "custom"];
const NESTING_MAX: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub options: Vec<String>,
    /// Other names under which a result may file the answer.
    names: Vec<String>,
}

/// The questions in a tool input.
pub fn questions(input: &Value) -> Vec<Question> {
    let parsed = embedded(input);
    let input = parsed.as_ref().unwrap_or(input);
    match input.get("questions").and_then(Value::as_array) {
        Some(list) => list.iter().filter_map(question).collect(),
        None => question(input).into_iter().collect(),
    }
}

fn question(value: &Value) -> Option<Question> {
    let field = |name: &str| {
        let text = value.get(name)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let text = ["question", "prompt", "message", "header"]
        .into_iter()
        .find_map(field)?;
    let options = ["options", "choices"]
        .iter()
        .find_map(|name| value.get(name)?.as_array())
        .map(|list| list.iter().filter_map(option).collect())
        .unwrap_or_default();
    Some(Question {
        names: ["id", "header"].into_iter().filter_map(field).collect(),
        text,
        options,
    })
}

fn option(value: &Value) -> Option<String> {
    let label = value.as_str().or_else(|| {
        ["label", "value", "title", "name"]
            .iter()
            .find_map(|name| value.get(name)?.as_str())
    })?;
    (!label.trim().is_empty()).then(|| label.trim().to_owned())
}

/// The answer to each question, in order.
pub fn answers(questions: &[Question], raw: &Value, text: &str) -> Vec<Option<String>> {
    let held = holder(raw, 0).or_else(|| holder(&Value::String(text.to_owned()), 0));
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            held.as_ref()
                .and_then(|held| pick(held, question, index, questions.len()))
                .or_else(|| from_text(text, question, questions.len()))
                .map(|answer| answer.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|answer| {
                    !matches!(
                        answer.as_str(),
                        "" | "Unanswered" | "(not answered)" | "No answer"
                    )
                })
        })
        .collect()
}

/// A JSON object or array that arrived as a string.
fn embedded(value: &Value) -> Option<Value> {
    let text = value.as_str()?.trim();
    if !text.starts_with(['{', '[']) {
        return None;
    }
    serde_json::from_str(text).ok()
}

/// The part of a result that holds the answers: the value of `answers`, or the object of a single question.
fn holder(value: &Value, depth: usize) -> Option<Value> {
    if depth > NESTING_MAX {
        return None;
    }
    match value {
        Value::String(_) => holder(&embedded(value)?, depth + 1),
        Value::Array(items) => {
            if items.iter().any(is_choice) {
                return Some(value.clone());
            }
            items.iter().find_map(|item| holder(item, depth + 1))
        }
        Value::Object(fields) => {
            if let Some(answers) = fields.get("answers").filter(|a| a.is_object() || a.is_array()) {
                return Some(answers.clone());
            }
            if is_choice(value) {
                return Some(Value::Array(vec![value.clone()]));
            }
            WRAPPERS
                .iter()
                .filter_map(|name| fields.get(*name))
                .find_map(|inner| holder(inner, depth + 1))
        }
        _ => None,
    }
}

/// An object that answers one question by itself.
fn is_choice(value: &Value) -> bool {
    ["selectedOptions", "selected", "answer", "customInput", "freeText"]
        .iter()
        .any(|name| value.get(name).is_some())
}

fn pick(held: &Value, question: &Question, index: usize, count: usize) -> Option<String> {
    match held {
        Value::Object(fields) => {
            let names = std::iter::once(&question.text).chain(&question.names);
            names
                .filter_map(|name| fields.get(name))
                .chain(fields.get(&index.to_string()))
                .find_map(leaf)
                .or_else(|| (count == 1 && fields.len() == 1).then(|| fields.values().find_map(leaf))?)
        }
        Value::Array(items) => {
            let named = items.iter().find(|item| {
                ["question", "id", "header"]
                    .iter()
                    .filter_map(|name| item.get(name)?.as_str())
                    .any(|name| name == question.text || question.names.iter().any(|n| n == name))
            });
            if named.is_some() {
                named.and_then(leaf)
            } else if count == 1 && items.iter().all(Value::is_string) {
                leaf(held)
            } else {
                items.get(index).and_then(leaf)
            }
        }
        _ => None,
    }
}

fn leaf(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => (!text.trim().is_empty()).then(|| text.trim().to_owned()),
        Value::Bool(yes) => Some(if *yes { "Yes" } else { "No" }.to_owned()),
        Value::Number(number) => Some(number.to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(leaf).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        Value::Object(fields) => {
            if fields.get("skipped") == Some(&Value::Bool(true)) {
                return None;
            }
            let chosen = CHOICE.iter().filter_map(|name| fields.get(*name)).find_map(leaf);
            let typed = TYPED
                .iter()
                .filter_map(|name| fields.get(*name)?.as_str())
                .find(|text| !text.trim().is_empty())
                .map(|text| text.trim().to_owned());
            match (chosen, typed) {
                (Some(chosen), Some(typed)) => Some(format!("{chosen}, {typed}")),
                (chosen, typed) => chosen.or(typed),
            }
        }
        Value::Null => None,
    }
}

/// Answers that only exist as a sentence.
fn from_text(text: &str, question: &Question, count: usize) -> Option<String> {
    // "Question"="Answer", "Question"="Answer".
    if let Some((_, after)) = text.split_once(&format!("\"{}\"=\"", question.text)) {
        let end = ["\", \"", "\". ", "\".\n"]
            .iter()
            .filter_map(|mark| after.find(mark))
            .min()
            .or_else(|| after.rfind('"'));
        return after.get(..end?).map(str::to_owned);
    }
    // **Header**: Answer
    let names = std::iter::once(&question.text).chain(&question.names);
    for name in names {
        for line in text.lines() {
            let line = line.trim_start_matches(['*', '-', ' ']);
            if let Some(rest) = line.strip_prefix(name.as_str())
                && let Some(answer) = rest.trim_start_matches('*').strip_prefix(':')
            {
                return Some(answer.trim_start_matches('*').trim().to_owned());
            }
        }
    }
    if count != 1 {
        return None;
    }
    let text = text.trim();
    [
        "User selected:",
        "User responded:",
        "User answered:",
        "User response:",
    ]
    .iter()
    .find_map(|prefix| text.strip_prefix(prefix))
    .map(|answer| answer.trim().to_owned())
    .or_else(|| same_option(text, &question.options).map(str::to_owned))
}

/// The one option that `text` repeats, without regard to case, spaces and a full stop.
pub fn same_option<'a>(text: &str, options: &'a [String]) -> Option<&'a str> {
    let plain = |s: &str| {
        let s = s.trim().trim_end_matches(['.', '!']).to_lowercase();
        let s = s.trim_end_matches("(recommended)");
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let wanted = plain(text);
    if wanted.is_empty() {
        return None;
    }
    let mut same = options.iter().filter(|option| plain(option) == wanted);
    match (same.next(), same.next()) {
        (Some(option), None) => Some(option),
        _ => None,
    }
}
