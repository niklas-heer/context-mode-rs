//! VS Code, local agent. <https://code.visualstudio.com/docs/agents/reference/hooks-reference>

use serde_json::{Value, json};

use super::{base, decision, json_output, questions};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct VsCode;

impl VsCode {
    fn tool(&self, tool: &Tool) -> (String, Value) {
        let (name, input) = match tool {
            Tool::Shell(command) => (
                "run_in_terminal",
                json!({"command": command, "explanation": "Run it", "isBackground": false}),
            ),
            Tool::Read(path, None) => ("read_file", json!({"filePath": path})),
            Tool::Read(path, Some((first, lines))) => (
                "read_file",
                json!({"filePath": path, "startLine": first, "endLine": first + lines - 1}),
            ),
            Tool::Grep(pattern) => ("grep_search", json!({"query": pattern, "isRegexp": false})),
            Tool::Fetch(url) => ("fetch_webpage", json!({"urls": [url], "query": "summary"})),
            Tool::Edit(path) => (
                "replace_string_in_file",
                json!({"filePath": path, "oldString": "a", "newString": "b"}),
            ),
            Tool::Ask(question, options) => ("vscode_askQuestions", questions(question, options)),
            Tool::Mcp(server, tool, input) => return (format!("mcp_{server}_{tool}"), input.clone()),
            Tool::Own(tool, input) => return (self.tool_name(tool), input.clone()),
        };
        (name.to_owned(), input)
    }
}

impl Host for VsCode {
    fn id(&self) -> &'static str {
        "vscode"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("mcp_context-mode-rs_{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::None
    }

    fn can_ask(&self) -> bool {
        true
    }

    fn compaction(&self) -> Compaction {
        Compaction::NextPrompt
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".config/Code/User"], &["code"])
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let (name, fields) = match event {
            Event::Start(Source::Startup) => ("SessionStart", json!({"source": "new"})),
            Event::Start(Source::Compact) => return None,
            Event::Prompt(prompt) => ("UserPromptSubmit", json!({"prompt": prompt})),
            Event::Compact => ("PreCompact", json!({"trigger": "auto"})),
            Event::Pre(t) => {
                let (name, input) = self.tool(t);
                (
                    "PreToolUse",
                    json!({"tool_name": name, "tool_input": input, "tool_use_id": site.call}),
                )
            }
            Event::Post(t, outcome) => {
                let (name, input) = self.tool(t);
                let response = match outcome {
                    Outcome::Text(text) => text.clone(),
                    Outcome::Failed { code, text } => format!("{text}\nCommand exited with code {code}"),
                    Outcome::Image => "[image]".to_owned(),
                    Outcome::Answer(answer) => {
                        json!({"answers": {"Choice": {"selected": [answer], "freeText": null, "skipped": false}}})
                            .to_string()
                    }
                };
                (
                    "PostToolUse",
                    json!({
                        "tool_name": name, "tool_input": input, "tool_use_id": site.call, "tool_response": response,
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
        decision(&json_output(output))
    }
}
