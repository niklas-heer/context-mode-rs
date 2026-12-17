//! Z Code. <https://zcode.z.ai/en/docs/hooks>

use serde_json::json;

use super::{base, claude_code, decision, json_output};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source};
use crate::proc::Finished;

pub struct ZCode;

impl Host for ZCode {
    fn id(&self) -> &'static str {
        "zcode"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("mcp__context-mode-rs__{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::None
    }

    /// The public page names only `startup` and `resume` as sources. CS-7 counts on `compact`.
    fn compaction(&self) -> Compaction {
        Compaction::SessionStart
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".zcode/cli"], &["zcode"])
    }

    fn env(&self, site: &Site<'_>) -> Vec<(&'static str, String)> {
        vec![
            ("ZCODE_PROJECT_DIR", site.cwd.display().to_string()),
            ("ZCODE_SESSION_ID", site.session.to_owned()),
            ("CLAUDE_PROJECT_DIR", site.cwd.display().to_string()),
            ("CLAUDE_SESSION_ID", site.session.to_owned()),
        ]
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        let own = |n: &str| self.tool_name(n);
        let (name, fields) = match event {
            Event::Start(source) => {
                let source = if *source == Source::Compact {
                    "compact"
                } else {
                    "startup"
                };
                ("SessionStart", json!({"source": source}))
            }
            Event::Prompt(prompt) => ("UserPromptSubmit", json!({"prompt": prompt})),
            Event::Compact => return None,
            Event::Pre(t) => {
                let (name, input) = claude_code::tool(t, own);
                (
                    "PreToolUse",
                    json!({"tool_name": name, "tool_input": input, "tool_use_id": site.call}),
                )
            }
            Event::Post(t, Outcome::Failed { code, text }) => {
                let (name, input) = claude_code::tool(t, own);
                (
                    "PostToolUseFailure",
                    json!({
                        "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                        "error": format!("Exit code {code}\n{text}"), "error_details": text, "is_interrupt": false,
                    }),
                )
            }
            Event::Post(t, outcome) => {
                let (name, input) = claude_code::tool(t, own);
                let response = match outcome {
                    Outcome::Image => json!([{"type": "image", "data": "iVBORw0KGgo="}]),
                    Outcome::Text(text) | Outcome::Answer(text) | Outcome::Failed { text, .. } => json!(text),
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
        json["permission_mode"] = json!("default");
        Some(Native {
            name: name.to_owned(),
            json,
        })
    }

    fn effect(&self, _event: &Event, output: &Finished) -> Effect {
        decision(&json_output(output))
    }
}
