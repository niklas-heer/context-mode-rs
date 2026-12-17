//! Copilot CLI. <https://docs.github.com/en/copilot/reference/hooks-configuration>
//!
//! The hook file is shared with VS Code and names its events in camelCase. Copilot CLI then sends camelCase fields and
//! its own tool names, and does not say which event it is.

use serde_json::{Value, json};

use super::{decision, json_output};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct CopilotCli;

impl CopilotCli {
    fn tool(&self, tool: &Tool) -> (String, Value) {
        let (name, input) = match tool {
            Tool::Shell(command) => ("bash", json!({"command": command, "description": "Run it"})),
            Tool::Read(path, None) => ("view", json!({"path": path})),
            Tool::Read(path, Some((first, lines))) => (
                "view",
                json!({"path": path, "view_range": [first, first + lines - 1]}),
            ),
            Tool::Grep(pattern) => ("grep", json!({"pattern": pattern})),
            Tool::Fetch(url) => ("web_fetch", json!({"url": url})),
            Tool::Edit(path) => ("edit", json!({"path": path, "old_str": "a", "new_str": "b"})),
            Tool::Ask(question, options) => ("ask_user", json!({"question": question, "choices": options})),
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
        let call = |t: &Tool| {
            let (name, input) = self.tool(t);
            json!({"toolName": name, "toolArgs": input})
        };
        let (name, mut json) = match event {
            Event::Start(Source::Startup) => ("sessionStart", json!({"source": "new"})),
            Event::Start(Source::Compact) => return None,
            Event::Prompt(prompt) => ("userPromptSubmitted", json!({"prompt": prompt})),
            Event::Compact => ("preCompact", json!({"trigger": "auto", "customInstructions": ""})),
            Event::Pre(t) => ("preToolUse", call(t)),
            Event::Post(t, Outcome::Failed { code, text }) => {
                let mut json = call(t);
                json["error"] = json!(format!("{text}\n<exited with exit code {code}>"));
                ("postToolUseFailure", json)
            }
            Event::Post(t, outcome) => {
                let mut result = json!({"resultType": "success"});
                match outcome {
                    Outcome::Image => {
                        result["textResultForLlm"] = json!("Viewed the image.");
                        result["binaryResultsForLlm"] =
                            json!([{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]);
                    }
                    Outcome::Answer(answer) => {
                        result["textResultForLlm"] = json!(format!("User selected: {answer}"));
                    }
                    Outcome::Text(text) | Outcome::Failed { text, .. } => {
                        result["textResultForLlm"] = json!(text);
                    }
                }
                let mut json = call(t);
                json["toolResult"] = result;
                ("postToolUse", json)
            }
        };
        json["sessionId"] = json!(site.session);
        json["timestamp"] = json!(1_797_501_600_000_u64);
        json["cwd"] = json!(site.cwd);
        if let Some((id, kind)) = site.subagent {
            json["agentId"] = json!(id);
            json["agentType"] = json!(kind);
        }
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
