//! Qwen Code. <https://github.com/QwenLM/qwen-code/blob/main/docs/users/features/hooks.md>

use serde_json::{Value, json};

use super::{base, decision, json_output, questions};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct Qwen;

impl Qwen {
    fn tool(&self, tool: &Tool) -> (String, Value) {
        let (name, input) = match tool {
            Tool::Shell(command) => (
                "run_shell_command",
                json!({"command": command, "is_background": false}),
            ),
            Tool::Read(path, None) => ("read_file", json!({"file_path": path})),
            Tool::Read(path, Some((first, lines))) => (
                "read_file",
                json!({"file_path": path, "offset": first, "limit": lines}),
            ),
            Tool::Grep(pattern) => ("grep_search", json!({"pattern": pattern})),
            Tool::Fetch(url) => ("web_fetch", json!({"url": url, "prompt": "Summarize it"})),
            Tool::Edit(path) => (
                "edit",
                json!({"file_path": path, "old_string": "a", "new_string": "b"}),
            ),
            Tool::Ask(question, options) => ("ask_user_question", questions(question, options)),
            Tool::Mcp(server, tool, input) => return (format!("mcp__{server}__{tool}"), input.clone()),
            Tool::Own(tool, input) => return (self.tool_name(tool), input.clone()),
        };
        (name.to_owned(), input)
    }
}

impl Host for Qwen {
    fn id(&self) -> &'static str {
        "qwen"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("mcp__context-mode-rs__{tool}")
    }

    /// Newer versions have `updatedToolOutput`. The table of section 10 does not use it.
    fn replace(&self) -> Replace {
        Replace::None
    }

    fn can_ask(&self) -> bool {
        true
    }

    fn compaction(&self) -> Compaction {
        Compaction::SessionStart
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".qwen"], &["qwen"])
    }

    fn env(&self, site: &Site<'_>) -> Vec<(&'static str, String)> {
        vec![("QWEN_PROJECT_DIR", site.cwd.display().to_string())]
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
                    json!({"source": source, "model": "qwen3-coder", "permission_mode": "default"}),
                )
            }
            Event::Prompt(prompt) => (
                "UserPromptSubmit",
                json!({"prompt": prompt, "submitted_prompt": prompt}),
            ),
            Event::Compact => (
                "PreCompact",
                json!({"trigger": "auto", "custom_instructions": ""}),
            ),
            Event::Pre(t) => {
                let (name, input) = self.tool(t);
                (
                    "PreToolUse",
                    json!({
                        "permission_mode": "default", "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                    }),
                )
            }
            Event::Post(t, Outcome::Failed { code, text }) => {
                let (name, input) = self.tool(t);
                (
                    "PostToolUseFailure",
                    json!({
                        "permission_mode": "default", "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                        "error": format!("Command exited with code {code}\n{text}"), "is_interrupt": false,
                    }),
                )
            }
            Event::Post(t, outcome) => {
                let (name, input) = self.tool(t);
                let content = match outcome {
                    Outcome::Image => {
                        json!([{"inlineData": {"mimeType": "image/png", "data": "iVBORw0KGgo="}}])
                    }
                    Outcome::Answer(answer) => {
                        json!(format!(
                            "User has provided the following answers:\n\n**Choice**: {answer}"
                        ))
                    }
                    Outcome::Text(text) | Outcome::Failed { text, .. } => json!(text),
                };
                (
                    "PostToolUse",
                    json!({
                        "permission_mode": "default", "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                        "tool_response": {"llmContent": content, "returnDisplay": "done"},
                    }),
                )
            }
        };
        let mut json = base(site, name, fields);
        json["timestamp"] = json!("2026-12-17T10:00:00.000Z");
        Some(Native {
            name: name.to_owned(),
            json,
        })
    }

    fn effect(&self, _event: &Event, output: &Finished) -> Effect {
        let reply = json_output(output);
        let mut effect = decision(&reply);
        effect.replace = reply["hookSpecificOutput"]["updatedToolOutput"]["llmContent"]
            .as_str()
            .map(str::to_owned);
        effect
    }
}
