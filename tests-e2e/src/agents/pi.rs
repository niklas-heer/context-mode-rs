//! Pi. <https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/extensions.md>
//!
//! The payload is the event object of `pi.on(name, …)`.

use serde_json::{Value, json};

use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct Pi;

pub(super) fn native(
    site: &Site<'_>,
    event: &Event,
    tool: impl Fn(&Tool) -> Option<(String, Value)>,
) -> Option<Native> {
    let (name, mut json) = match event {
        Event::Start(Source::Startup) => ("session_start", json!({"reason": "startup"})),
        Event::Start(Source::Compact) => return None,
        Event::Prompt(prompt) => (
            "before_agent_start",
            json!({
                "messageType": "user", "prompt": prompt, "images": [], "systemPrompt": "You are a coding agent.",
            }),
        ),
        Event::Compact => (
            "session_compact",
            json!({
                "reason": "threshold", "willRetry": false, "fromExtension": false,
                "compactionEntry": {"type": "compaction", "summary": "The work so far."},
            }),
        ),
        Event::Pre(t) => {
            let (name, input) = tool(t)?;
            (
                "tool_call",
                json!({"toolName": name, "toolCallId": site.call, "input": input}),
            )
        }
        Event::Post(t, outcome) => {
            let (name, input) = tool(t)?;
            let content = match outcome {
                Outcome::Image => json!([{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]),
                Outcome::Failed { code, text } if matches!(t, Tool::Shell(_)) => {
                    json!([{"type": "text", "text": format!("{text}\n\nCommand exited with code {code}")}])
                }
                Outcome::Answer(answer) => {
                    json!([{"type": "text", "text": format!("User selected: {answer}")}])
                }
                Outcome::Text(text) | Outcome::Failed { text, .. } => json!([{"type": "text", "text": text}]),
            };
            (
                "tool_result",
                json!({
                    "toolName": name, "toolCallId": site.call, "input": input, "content": content,
                    "details": {"truncation": null}, "isError": matches!(outcome, Outcome::Failed { .. }),
                }),
            )
        }
    };
    json["type"] = json!(name);
    Some(Native {
        name: name.to_owned(),
        json,
    })
}

/// The built-in tools. Pi has no web fetch, no question tool and names MCP tools itself.
fn tool(tool: &Tool) -> Option<(String, Value)> {
    let (name, input) = match tool {
        Tool::Shell(command) => ("bash", json!({"command": command})),
        Tool::Read(path, None) => ("read", json!({"path": path})),
        Tool::Read(path, Some((first, lines))) => {
            ("read", json!({"path": path, "offset": first, "limit": lines}))
        }
        Tool::Grep(pattern) => ("grep", json!({"pattern": pattern})),
        Tool::Edit(path) => (
            "edit",
            json!({"path": path, "edits": [{"oldText": "a", "newText": "b"}]}),
        ),
        Tool::Own(tool, input) => return Some((tool.clone(), input.clone())),
        Tool::Fetch(_) | Tool::Ask(..) | Tool::Mcp(..) => return None,
    };
    Some((name.to_owned(), input))
}

impl Host for Pi {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn tool_name(&self, tool: &str) -> String {
        tool.to_owned()
    }

    fn replace(&self) -> Replace {
        Replace::All
    }

    fn compaction(&self) -> Compaction {
        Compaction::NextPrompt
    }

    fn in_process(&self) -> bool {
        true
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".pi/agent"], &["pi"])
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        native(site, event, tool)
    }

    fn effect(&self, _event: &Event, _output: &Finished) -> Effect {
        panic!("Pi has no hook process")
    }
}
