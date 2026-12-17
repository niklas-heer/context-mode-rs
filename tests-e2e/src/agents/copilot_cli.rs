//! Copilot CLI. <https://docs.github.com/en/copilot/reference/hooks-configuration>
//!
//! The hook file is shared with VS Code, so the events use the PascalCase names. Copilot CLI then sends snake case
//! fields and Claude's tool names.

use serde_json::{Value, json};

use super::{base, decision, json_output};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct CopilotCli;

impl CopilotCli {
    fn tool(&self, tool: &Tool) -> (String, Value) {
        let (name, input) = match tool {
            Tool::Shell(command) => ("Bash", json!({"command": command, "description": "Run it"})),
            Tool::Read(path, None) => ("Read", json!({"path": path})),
            Tool::Read(path, Some((first, lines))) => (
                "Read",
                json!({"path": path, "view_range": [first, first + lines - 1]}),
            ),
            Tool::Grep(pattern) => ("Grep", json!({"pattern": pattern})),
            Tool::Fetch(url) => ("WebFetch", json!({"url": url})),
            Tool::Edit(path) => ("Edit", json!({"path": path, "old_str": "a", "new_str": "b"})),
            Tool::Ask(question, options) => (
                "AskUserQuestion",
                json!({"question": question, "choices": options}),
            ),
            Tool::Mcp(server, tool, input) => return (format!("{server}-{tool}"), input.clone()),
            Tool::Own(tool, input) => return (self.tool_name(tool), input.clone()),
        };
        (name.to_owned(), input)
    }
}

impl Host for CopilotCli {
    fn id(&self) -> &'static str {
        "copilot-cli"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("context-mode-rs-{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::All
    }

    fn compaction(&self) -> Compaction {
        Compaction::NextPrompt
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".copilot"], &["copilot"])
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let (name, fields) = match event {
            Event::Start(Source::Startup) => ("SessionStart", json!({"source": "startup"})),
            Event::Start(Source::Compact) => return None,
            Event::Prompt(prompt) => ("UserPromptSubmit", json!({"prompt": prompt})),
            Event::Compact => (
                "PreCompact",
                json!({"trigger": "auto", "custom_instructions": ""}),
            ),
            Event::Pre(t) => {
                let (name, input) = self.tool(t);
                ("PreToolUse", json!({"tool_name": name, "tool_input": input}))
            }
            Event::Post(t, Outcome::Failed { code, text }) => {
                let (name, input) = self.tool(t);
                (
                    "PostToolUseFailure",
                    json!({
                        "tool_name": name, "tool_input": input, "error": format!("{text}\n<exited with exit code {code}>"),
                    }),
                )
            }
            Event::Post(t, outcome) => {
                let (name, input) = self.tool(t);
                let mut result = json!({"result_type": "success"});
                match outcome {
                    Outcome::Image => {
                        result["text_result_for_llm"] = json!("Viewed the image.");
                        result["binary_results_for_llm"] =
                            json!([{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]);
                    }
                    Outcome::Answer(answer) => {
                        result["text_result_for_llm"] = json!(format!("User selected: {answer}"));
                    }
                    Outcome::Text(text) | Outcome::Failed { text, .. } => {
                        result["text_result_for_llm"] = json!(text);
                    }
                }
                (
                    "PostToolUse",
                    json!({"tool_name": name, "tool_input": input, "tool_result": result}),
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
        if let Some(result) = reply.get("modifiedResult") {
            effect.replace = result["textResultForLlm"].as_str().map(str::to_owned);
            effect.replaced_result = Some(result.clone());
        }
        effect
    }
}
