//! OMP (oh-my-pi). <https://github.com/can1357/oh-my-pi/blob/main/docs/extensions.md>
//!
//! The same event names as Pi.

use serde_json::{Value, json};

use super::{pi, questions};
use crate::agent::{Compaction, Effect, Event, Host, Native, Replace, Site, Tool};
use crate::proc::Finished;

pub struct Omp;

fn tool(tool: &Tool) -> Option<(String, Value)> {
    let (name, input) = match tool {
        Tool::Shell(command) => ("bash", json!({"command": command})),
        Tool::Read(path, None) => ("read", json!({"path": path})),
        Tool::Read(path, Some((first, lines))) => {
            ("read", json!({"path": path, "offset": first, "limit": lines}))
        }
        Tool::Grep(pattern) => ("grep", json!({"pattern": pattern})),
        Tool::Edit(path) => ("edit", json!({"path": path, "old_text": "a", "new_text": "b"})),
        Tool::Ask(question, options) => ("ask", questions(question, options)),
        Tool::Mcp(server, tool, input) => return Some((format!("mcp__{server}_{tool}"), input.clone())),
        Tool::Own(tool, input) => return Some((tool.clone(), input.clone())),
        // `read` opens URLs. There is no separate fetch tool.
        Tool::Fetch(_) => return None,
    };
    Some((name.to_owned(), input))
}

impl Host for Omp {
    fn id(&self) -> &'static str {
        "omp"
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
        (&[".omp/agent"], &["omp"])
    }

    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native> {
        pi::native(site, event, tool)
    }

    fn effect(&self, _event: &Event, _output: &Finished) -> Effect {
        panic!("OMP has no hook process")
    }
}
