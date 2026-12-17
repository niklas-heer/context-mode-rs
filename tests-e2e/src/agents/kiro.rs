//! Kiro. <https://kiro.dev/docs/hooks/types/>
//!
//! Denials are exit code 2 with the reason on stderr. Text on stdout is context for the model.

use serde_json::{Value, json};

use super::base;
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct Kiro;

impl Kiro {
    fn tool(&self, tool: &Tool) -> Option<(String, Value)> {
        let (name, input) = match tool {
            Tool::Shell(command) => ("execute_bash", json!({"command": command})),
            Tool::Read(path, None) => ("read_file", json!({"path": path})),
            Tool::Read(path, Some((first, lines))) => (
                "read_file",
                json!({"path": path, "start_line": first, "end_line": first + lines - 1}),
            ),
            Tool::Grep(pattern) => ("grep_search", json!({"query": pattern})),
            Tool::Fetch(url) => ("web_fetch", json!({"url": url})),
            Tool::Edit(path) => ("str_replace", json!({"path": path, "oldStr": "a", "newStr": "b"})),
            Tool::Ask(..) => return None,
            Tool::Mcp(server, tool, input) => return Some((format!("@{server}/{tool}"), input.clone())),
            Tool::Own(tool, input) => return Some((self.tool_name(tool), input.clone())),
        };
        Some((name.to_owned(), input))
    }
}

impl Host for Kiro {
    fn id(&self) -> &'static str {
        "kiro"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("@context-mode-rs/{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::None
    }

    fn compaction(&self) -> Compaction {
        Compaction::Never
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".kiro"], &["kiro-cli", "kiro"])
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let (name, fields) = match event {
            Event::Start(Source::Startup) => ("SessionStart", json!({})),
            Event::Start(Source::Compact) | Event::Compact => return None,
            Event::Prompt(prompt) => ("UserPromptSubmit", json!({"prompt": prompt})),
            Event::Pre(t) => {
                let (name, input) = self.tool(t)?;
                ("PreToolUse", json!({"tool_name": name, "tool_input": input}))
            }
            Event::Post(t, outcome) => {
                let (name, input) = self.tool(t)?;
                let response = match (t, outcome) {
                    (Tool::Shell(_), Outcome::Text(text)) => json!({
                        "success": true, "result": [{"exit_status": "exit status: 0", "stdout": text, "stderr": ""}],
                    }),
                    (Tool::Shell(_), Outcome::Failed { code, text }) => json!({
                        "success": false,
                        "result": [{"exit_status": format!("exit status: {code}"), "stdout": "", "stderr": text}],
                    }),
                    (_, Outcome::Failed { text, .. }) => json!({"success": false, "result": [text]}),
                    (_, Outcome::Image) => json!({"success": true, "result": [{"image": "iVBORw0KGgo="}]}),
                    (_, Outcome::Text(text) | Outcome::Answer(text)) => {
                        json!({"success": true, "result": [text]})
                    }
                };
                (
                    "PostToolUse",
                    json!({"tool_name": name, "tool_input": input, "tool_response": response}),
                )
            }
        };
        let mut json = base(site, name, fields);
        json.as_object_mut()?.remove("transcript_path");
        Some(Native {
            name: name.to_owned(),
            json,
        })
    }

    fn effect(&self, _event: &Event, output: &Finished) -> Effect {
        match output.code {
            Some(0) => Effect {
                inject: Some(output.out().trim().to_owned()).filter(|t| !t.is_empty()),
                ..Effect::default()
            },
            Some(2) => Effect {
                deny: Some(output.err()),
                ..Effect::default()
            },
            other => panic!("exit {other:?} breaks the tool call. stderr: {}", output.err()),
        }
    }
}
