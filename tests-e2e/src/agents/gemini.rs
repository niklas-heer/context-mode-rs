//! Gemini CLI. <https://github.com/google-gemini/gemini-cli/blob/main/docs/hooks/reference.md>

use serde_json::{Value, json};

use super::{base, block_is_replacement, decision, json_output, questions};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct Gemini;

impl Gemini {
    fn tool(&self, tool: &Tool) -> (String, Value) {
        let (name, input) = match tool {
            Tool::Shell(command) => (
                "run_shell_command",
                json!({"command": command, "description": "Run it"}),
            ),
            Tool::Read(path, None) => ("read_file", json!({"file_path": path})),
            Tool::Read(path, Some((first, lines))) => (
                "read_file",
                json!({"file_path": path, "start_line": first, "end_line": first + lines - 1}),
            ),
            Tool::Grep(pattern) => ("grep_search", json!({"pattern": pattern})),
            // The URL is part of the prompt.
            Tool::Fetch(url) => ("web_fetch", json!({"prompt": format!("Summarize {url} for me")})),
            Tool::Edit(path) => (
                "replace",
                json!({"file_path": path, "old_string": "a", "new_string": "b", "instruction": "fix"}),
            ),
            Tool::Ask(question, options) => ("ask_user", questions(question, options)),
            Tool::Mcp(server, tool, input) => return (format!("mcp_{server}_{tool}"), input.clone()),
            Tool::Own(tool, input) => return (self.tool_name(tool), input.clone()),
        };
        (name.to_owned(), input)
    }
}

impl Host for Gemini {
    fn id(&self) -> &'static str {
        "gemini"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("mcp_context-mode-rs_{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::All
    }

    fn compaction(&self) -> Compaction {
        Compaction::NextPrompt
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".gemini"], &["gemini"])
    }

    fn env(&self, site: &Site<'_>) -> Vec<(&'static str, String)> {
        vec![
            ("GEMINI_PROJECT_DIR", site.cwd.display().to_string()),
            ("GEMINI_SESSION_ID", site.session.to_owned()),
        ]
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let (name, fields) = match event {
            Event::Start(Source::Startup) => ("SessionStart", json!({"source": "startup"})),
            Event::Start(Source::Compact) => return None,
            Event::Prompt(prompt) => ("BeforeAgent", json!({"prompt": prompt})),
            Event::Compact => ("PreCompress", json!({"trigger": "auto"})),
            Event::Pre(t) => {
                let (name, input) = self.tool(t);
                ("BeforeTool", json!({"tool_name": name, "tool_input": input}))
            }
            Event::Post(t, outcome) => {
                let (name, input) = self.tool(t);
                let content = match outcome {
                    Outcome::Text(text) if matches!(t, Tool::Shell(_)) => json!(format!("Output: {text}")),
                    Outcome::Text(text) => json!(text),
                    Outcome::Failed { code, text } => json!(format!("Output: {text}\nExit Code: {code}")),
                    Outcome::Image => {
                        json!([{"inlineData": {"mimeType": "image/png", "data": "iVBORw0KGgo="}}])
                    }
                    Outcome::Answer(answer) => json!(json!({"answers": {"0": answer}}).to_string()),
                };
                (
                    "AfterTool",
                    json!({
                        "tool_name": name, "tool_input": input,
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

    fn effect(&self, event: &Event, output: &Finished) -> Effect {
        let effect = decision(&json_output(output));
        // `decision: "deny"` in `AfterTool` replaces the result with the reason.
        if matches!(event, Event::Post(..)) {
            block_is_replacement(effect)
        } else {
            effect
        }
    }
}
