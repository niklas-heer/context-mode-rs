//! Claude Code. <https://code.claude.com/docs/en/hooks>

use serde_json::{Value, json};

use super::{base, decision, json_output, questions};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct ClaudeCode;

/// Tool name and input. Z Code uses the same names.
pub(super) fn tool(tool: &Tool, own: impl Fn(&str) -> String) -> (String, Value) {
    let (name, input) = match tool {
        Tool::Shell(command) => ("Bash", json!({"command": command, "description": "Run it"})),
        Tool::Read(path, None) => ("Read", json!({"file_path": path})),
        Tool::Read(path, Some((first, lines))) => (
            "Read",
            json!({"file_path": path, "offset": first, "limit": lines}),
        ),
        Tool::Grep(pattern) => ("Grep", json!({"pattern": pattern, "output_mode": "content"})),
        Tool::Fetch(url) => ("WebFetch", json!({"url": url, "prompt": "Summarize it"})),
        Tool::Edit(path) => (
            "Edit",
            json!({"file_path": path, "old_string": "a", "new_string": "b"}),
        ),
        Tool::Ask(question, options) => ("AskUserQuestion", questions(question, options)),
        Tool::Mcp(server, tool, input) => return (format!("mcp__{server}__{tool}"), input.clone()),
        Tool::Own(tool, input) => return (own(tool), input.clone()),
    };
    (name.to_owned(), input)
}

fn response(tool: &Tool, outcome: &Outcome) -> Value {
    match (tool, outcome) {
        (Tool::Shell(_), Outcome::Text(text)) => {
            json!({"stdout": text, "stderr": "", "interrupted": false, "isImage": false})
        }
        (Tool::Shell(_), Outcome::Image) => {
            json!({"stdout": "data:image/png;base64,iVBORw0KGgo=", "stderr": "", "interrupted": false, "isImage": true})
        }
        (Tool::Read(path, _), Outcome::Text(text)) => {
            let lines = text.lines().count();
            json!({"type": "text", "file": {
                "filePath": path, "content": text, "numLines": lines, "startLine": 1, "totalLines": lines,
            }})
        }
        (Tool::Read(..), Outcome::Image) => {
            json!({"type": "image", "file": {"base64": "iVBORw0KGgo=".repeat(1000), "type": "image/png", "originalSize": 9000}})
        }
        (Tool::Grep(_), Outcome::Text(text)) => {
            json!({"mode": "content", "numFiles": 1, "filenames": [], "content": text, "numLines": text.lines().count()})
        }
        (Tool::Fetch(url), Outcome::Text(text)) => {
            json!({"bytes": text.len(), "code": 200, "codeText": "OK", "result": text, "durationMs": 3, "url": url})
        }
        (Tool::Edit(path), _) => {
            json!({"filePath": path, "oldString": "a", "newString": "b", "replaceAll": false})
        }
        (Tool::Ask(question, _), Outcome::Answer(answer)) => json!({"answers": {question: answer}}),
        (_, Outcome::Text(text) | Outcome::Answer(text)) => json!([{"type": "text", "text": text}]),
        (_, Outcome::Image) => json!([{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]),
        (_, Outcome::Failed { text, .. }) => json!(text),
    }
}

/// All text inside a tool result.
pub(super) fn result_text(result: &Value) -> Option<String> {
    for path in ["/stdout", "/file/content", "/content", "/result", "/output"] {
        if let Some(text) = result.pointer(path).and_then(Value::as_str) {
            return Some(text.to_owned());
        }
    }
    match result {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(parts.iter().filter_map(|p| p["text"].as_str()).collect()),
        Value::Object(_) if result["content"].is_array() => result_text(&result["content"]),
        _ => None,
    }
}

impl Host for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("mcp__context-mode-rs__{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::All
    }

    fn can_ask(&self) -> bool {
        true
    }

    fn compaction(&self) -> Compaction {
        Compaction::SessionStart
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".claude"], &["claude"])
    }

    fn env(&self, site: &Site<'_>) -> Vec<(&'static str, String)> {
        vec![
            ("CLAUDE_PROJECT_DIR", site.cwd.display().to_string()),
            ("CLAUDE_CODE_SESSION_ID", site.session.to_owned()),
        ]
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let (name, fields) = match event {
            Event::Start(source) => {
                let source = if *source == Source::Compact {
                    "compact"
                } else {
                    "startup"
                };
                (
                    "SessionStart",
                    json!({"source": source, "model": "claude-opus-5-5"}),
                )
            }
            Event::Prompt(prompt) => (
                "UserPromptSubmit",
                json!({"prompt": prompt, "permission_mode": "default"}),
            ),
            Event::Compact => (
                "PreCompact",
                json!({"trigger": "auto", "custom_instructions": ""}),
            ),
            Event::Pre(t) => {
                let (name, input) = tool(t, |n| self.tool_name(n));
                (
                    "PreToolUse",
                    json!({
                        "permission_mode": "default", "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                    }),
                )
            }
            Event::Post(t, Outcome::Failed { code, text }) => {
                let (name, input) = tool(t, |n| self.tool_name(n));
                (
                    "PostToolUseFailure",
                    json!({
                        "permission_mode": "default", "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                        "error": format!("Exit code {code}\n{text}"), "is_interrupt": false,
                    }),
                )
            }
            Event::Post(t, outcome) => {
                let (name, input) = tool(t, |n| self.tool_name(n));
                (
                    "PostToolUse",
                    json!({
                        "permission_mode": "default", "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                        "tool_response": response(t, outcome), "duration_ms": 12,
                    }),
                )
            }
        };
        Some(Native {
            name: name.to_owned(),
            json: base(site, name, fields),
        })
    }

    fn effect(&self, _event: &Event, output: &Finished) -> Effect {
        let reply = json_output(output);
        let mut effect = decision(&reply);
        let specific = &reply["hookSpecificOutput"];
        let updated = specific
            .get("updatedToolOutput")
            .or_else(|| specific.get("updatedMCPToolOutput"));
        if let Some(result) = updated {
            effect.replace = result_text(result);
            effect.replaced_result = Some(result.clone());
        }
        effect
    }
}
