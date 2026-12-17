//! Codex. <https://developers.openai.com/codex/hooks>

use std::io::Write as _;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::{base, decision, json_output};
use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Replace, Site, Source, Tool};
use crate::proc::Finished;

pub struct Codex;

impl Codex {
    /// Codex has no read and no web fetch tool. It uses the shell.
    fn tool(&self, wanted: &Tool) -> Option<(String, Value)> {
        Some(match wanted {
            Tool::Shell(command) => ("Bash".to_owned(), json!({"command": command})),
            Tool::Edit(path) => {
                let change = format!(
                    "*** Begin Patch\n*** Update File: {}\n@@\n-a\n+b\n*** End Patch\n",
                    path.display()
                );
                ("apply_patch".to_owned(), json!({"command": change}))
            }
            Tool::Ask(question, options) => {
                let options: Vec<Value> = options
                    .iter()
                    .map(|o| json!({"label": o, "description": "a choice"}))
                    .collect();
                (
                    "request_user_input".to_owned(),
                    json!({"questions": [
                        {"id": "choice", "header": "Choice", "question": question, "options": options},
                    ]}),
                )
            }
            Tool::Mcp(server, tool, input) => (format!("mcp__{server}__{tool}"), input.clone()),
            Tool::Own(tool, input) => (self.tool_name(tool), input.clone()),
            Tool::Read(..) | Tool::Grep(_) | Tool::Fetch(_) => return None,
        })
    }
}

/// The hook gets only the output of a command, and of a long one only both ends. The transcript of the session has the
/// exit code and the whole output by then. Seen with Codex 0.178.0.
fn shell_response(site: &Site<'_>, code: i32, text: &str) -> Value {
    let item = json!({
        "type": "CommandExecution", "id": site.call, "command": ["/usr/bin/bash", "-lc", "command"],
        "status": if code == 0 { "completed" } else { "failed" }, "aggregated_output": text, "exit_code": code,
    });
    let line = json!({"type": "event_msg", "payload": {"type": "item_completed", "item": item}});
    let mut file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(transcript(site))
        .unwrap();
    writeln!(file, "{line}").unwrap();
    if text.len() <= 2 * KEPT {
        return json!(text);
    }
    let (start, end) = (
        text.floor_char_boundary(KEPT),
        text.ceil_char_boundary(text.len() - KEPT),
    );
    json!(format!(
        "Warning: truncated output (original token count: {})\nTotal output lines: {}\n\n{}…{} tokens truncated…{}",
        text.len() / 4,
        text.lines().count(),
        text.get(..start).unwrap(),
        (end - start) / 4,
        text.get(end..).unwrap()
    ))
}

/// Bytes at each end of a long output that Codex keeps.
const KEPT: usize = 20_000;

/// In the directory of the test world, which is the temporary directory around the project.
fn transcript(site: &Site<'_>) -> PathBuf {
    let temporary = std::env::temp_dir();
    let root = site
        .cwd
        .ancestors()
        .find(|dir| dir.parent() == Some(&temporary))
        .unwrap_or(&temporary);
    root.join(format!("rollout-{}.jsonl", site.session))
}

impl Host for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn tool_name(&self, tool: &str) -> String {
        format!("mcp__context_mode_rs__{tool}")
    }

    fn replace(&self) -> Replace {
        Replace::Mcp
    }

    fn compaction(&self) -> Compaction {
        Compaction::SessionStart
    }

    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[".codex"], &["codex"])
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
                    json!({"source": source, "permission_mode": "default"}),
                )
            }
            Event::Prompt(prompt) => (
                "UserPromptSubmit",
                json!({"turn_id": "turn-1", "prompt": prompt, "permission_mode": "default"}),
            ),
            Event::Compact => ("PreCompact", json!({"turn_id": "turn-1", "trigger": "auto"})),
            Event::Pre(t) => {
                let (name, input) = self.tool(t)?;
                (
                    "PreToolUse",
                    json!({
                        "turn_id": "turn-1", "permission_mode": "default",
                        "tool_name": name, "tool_input": input, "tool_use_id": site.call,
                    }),
                )
            }
            Event::Post(t, outcome) => {
                let (name, input) = self.tool(t)?;
                let response = match (t, outcome) {
                    (Tool::Shell(_), Outcome::Text(text)) => shell_response(site, 0, text),
                    (Tool::Shell(_), Outcome::Failed { code, text }) => shell_response(site, *code, text),
                    (Tool::Ask(..), Outcome::Answer(answer)) => {
                        json!(json!({"answers": {"choice": {"answers": [answer]}}}).to_string())
                    }
                    (Tool::Mcp(..) | Tool::Own(..), Outcome::Failed { text, .. }) => {
                        json!({"content": [{"type": "text", "text": text}], "isError": true})
                    }
                    (Tool::Mcp(..) | Tool::Own(..), Outcome::Text(text)) => {
                        json!({"content": [{"type": "text", "text": text}], "isError": false})
                    }
                    (_, Outcome::Image) => {
                        json!({"content": [{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]})
                    }
                    (_, Outcome::Text(text) | Outcome::Answer(text) | Outcome::Failed { text, .. }) => {
                        json!(text)
                    }
                };
                (
                    "PostToolUse",
                    json!({
                        "turn_id": "turn-1", "permission_mode": "default",
                        "tool_name": name, "tool_input": input, "tool_use_id": site.call, "tool_response": response,
                    }),
                )
            }
        };
        let mut json = base(site, name, fields);
        json["model"] = json!("gpt-5.6-sol");
        json["transcript_path"] = json!(transcript(site));
        Some(Native {
            name: name.to_owned(),
            json,
        })
    }

    fn effect(&self, event: &Event, output: &Finished) -> Effect {
        let reply = json_output(output);
        let mut effect = decision(&reply);
        // `continue: false` after a tool puts the reason in place of the result. `decision: "block"` would also mark
        // the result as an error.
        if matches!(event, Event::Post(..)) && reply["continue"] == false {
            effect.replace = reply["reason"].as_str().map(str::to_owned);
        }
        effect
    }
}
