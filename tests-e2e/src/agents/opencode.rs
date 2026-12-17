//! OpenCode. <https://opencode.ai/docs/plugins/>, types in `@opencode-ai/plugin`.
//!
//! A plugin hook gets two objects, `input` and `output`. The plugin sends both under these names.

use serde_json::{Value, json};

use super::questions;
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct OpenCode;

fn tool(tool: &Tool) -> (String, Value) {
    let (name, input) = match tool {
        Tool::Shell(command) => ("bash", json!({"command": command, "description": "Run it"})),
        Tool::Read(path, None) => ("read", json!({"filePath": path})),
        Tool::Read(path, Some((first, lines))) => {
            ("read", json!({"filePath": path, "offset": first, "limit": lines}))
        }
        Tool::Grep(pattern) => ("grep", json!({"pattern": pattern})),
        Tool::Fetch(url) => ("webfetch", json!({"url": url, "format": "markdown"})),
        Tool::Edit(path) => (
            "edit",
            json!({"filePath": path, "oldString": "a", "newString": "b"}),
        ),
        Tool::Ask(question, options) => ("question", questions(question, options)),
        Tool::Mcp(server, tool, input) => return (format!("{server}_{tool}"), input.clone()),
        Tool::Own(tool, input) => return (tool.clone(), input.clone()),
    };
    (name.to_owned(), input)
}

impl Host for OpenCode {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn tool_name(&self, tool: &str) -> String {
        tool.to_owned()
    }

    fn replace(&self) -> Replace {
        Replace::All
    }

    fn compaction(&self) -> Compaction {
        Compaction::Event
    }

    fn in_process(&self) -> bool {
        true
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".config/opencode"], &["opencode"])
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let (name, json) = match event {
            Event::Start(Source::Startup) => ("session.created", json!({"info": {"id": site.session}})),
            Event::Start(Source::Compact) => return None,
            Event::Prompt(prompt) => (
                "chat.message",
                json!({
                    "input": {"sessionID": site.session},
                    "output": {"message": {"role": "user"}, "parts": [{"type": "text", "text": prompt}]},
                }),
            ),
            Event::Compact => (
                "experimental.session.compacting",
                json!({"input": {"sessionID": site.session}, "output": {"context": []}}),
            ),
            Event::Pre(t) => {
                let (name, args) = tool(t);
                (
                    "tool.execute.before",
                    json!({
                        "input": {"tool": name, "sessionID": site.session, "callID": site.call},
                        "output": {"args": args},
                    }),
                )
            }
            Event::Post(t, outcome) => {
                let (name, args) = tool(t);
                let (output, metadata) = match outcome {
                    Outcome::Text(text) => (text.clone(), json!({"exit": 0, "truncated": false})),
                    Outcome::Failed { code, text } => {
                        (text.clone(), json!({"exit": code, "truncated": false}))
                    }
                    Outcome::Image => ("Image read successfully".to_owned(), json!({})),
                    Outcome::Answer(answer) => (
                        format!("User has answered your questions: \"…\"=\"{answer}\""),
                        json!({"answers": [[answer]]}),
                    ),
                };
                let mut result = json!({"title": "Run it", "output": output, "metadata": metadata});
                if matches!(outcome, Outcome::Image) {
                    result["attachments"] =
                        json!([{"type": "file", "mime": "image/png", "url": "data:image/png;base64,iVBO"}]);
                }
                let input =
                    json!({"tool": name, "sessionID": site.session, "callID": site.call, "args": args});
                ("tool.execute.after", json!({"input": input, "output": result}))
            }
        };
        Some(Native {
            name: name.to_owned(),
            json,
        })
    }

    fn effect(&self, _event: &Event, _output: &Finished) -> Effect {
        panic!("OpenCode has no hook process")
    }
}
