//! What the eleven agents have in common from a test's point of view.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::proc::Finished;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Startup,
    Compact,
}

#[derive(Debug, Clone)]
pub enum Tool {
    Shell(String),
    /// With an optional first line and number of lines.
    Read(PathBuf, Option<(u64, u64)>),
    Grep(String),
    Fetch(String),
    Edit(PathBuf),
    /// Server, tool, input.
    Mcp(String, String, Value),
    /// One of our tools, by bare name.
    Own(String, Value),
    /// The agent's question tool: question and options.
    Ask(String, Vec<String>),
}

impl Tool {
    pub fn shell(command: impl Into<String>) -> Self {
        Self::Shell(command.into())
    }

    pub fn read(path: impl Into<PathBuf>) -> Self {
        Self::Read(path.into(), None)
    }
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Text(String),
    Failed {
        code: i32,
        text: String,
    },
    /// A result that text cannot stand for.
    Image,
    /// The user's choice in a question tool.
    Answer(String),
}

#[derive(Debug, Clone)]
pub enum Event {
    Start(Source),
    Prompt(String),
    Pre(Tool),
    Post(Tool, Outcome),
    /// The agent is about to compact, or has just done it, whichever it reports.
    Compact,
}

impl Event {
    pub fn prompt(text: impl Into<String>) -> Self {
        Self::Prompt(text.into())
    }

    pub fn post(tool: Tool, text: impl Into<String>) -> Self {
        Self::Post(tool, Outcome::Text(text.into()))
    }

    pub fn failed(tool: Tool, code: i32, text: impl Into<String>) -> Self {
        let text = text.into();
        Self::Post(tool, Outcome::Failed { code, text })
    }
}

/// Where an event happens.
#[derive(Debug, Clone)]
pub struct Site<'a> {
    pub session: &'a str,
    pub cwd: &'a Path,
    pub call: &'a str,
    /// Id and type of the subagent that makes the call.
    pub subagent: Option<(&'a str, &'a str)>,
}

/// An event as the agent writes it. `name` is separate because the bridge carries it outside the payload.
#[derive(Debug, Clone)]
pub struct Native {
    pub name: String,
    pub json: Value,
}

/// A native reply, read back.
#[derive(Debug, Clone, Default)]
pub struct Effect {
    pub deny: Option<String>,
    pub ask: Option<String>,
    pub rewrite: Option<Value>,
    /// Text that replaces the tool result.
    pub replace: Option<String>,
    /// The replacement in the agent's own shape.
    pub replaced_result: Option<Value>,
    pub inject: Option<String>,
}

impl Effect {
    /// The agent goes on as if we were not there.
    pub fn is_nothing(&self) -> bool {
        self.deny.is_none()
            && self.ask.is_none()
            && self.rewrite.is_none()
            && self.replace.is_none()
            && self.inject.is_none()
    }

    #[track_caller]
    pub fn nothing(&self) {
        assert!(self.is_nothing(), "expected no effect: {self:?}");
    }

    #[track_caller]
    pub fn allowed(&self) {
        assert!(
            self.deny.is_none() && self.ask.is_none(),
            "expected the call to be allowed: {self:?}"
        );
    }

    #[track_caller]
    pub fn denied(&self) -> &str {
        self.deny
            .as_deref()
            .unwrap_or_else(|| panic!("expected a denial: {self:?}"))
    }

    #[track_caller]
    pub fn replaced(&self) -> &str {
        self.replace
            .as_deref()
            .unwrap_or_else(|| panic!("expected a replacement: {self:?}"))
    }

    pub fn injected(&self) -> &str {
        self.inject.as_deref().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replace {
    None,
    /// Results of MCP tools only.
    Mcp,
    All,
}

/// When the state block arrives after a compaction (CS-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compaction {
    /// In the reply to a session start with source `compact`.
    SessionStart,
    /// With the prompt after the compaction event.
    NextPrompt,
    /// In the reply to the compaction event itself.
    Event,
    Never,
}

/// One agent: the table rows of section 10 that a test can check, and its native format.
pub trait Host: Sync {
    /// The value of `--agent`.
    fn id(&self) -> &'static str;

    /// The name the model uses for one of our tools.
    fn tool_name(&self, tool: &str) -> String;

    fn replace(&self) -> Replace;

    fn can_ask(&self) -> bool {
        false
    }

    fn compaction(&self) -> Compaction;

    /// True for agents that load our JavaScript and reach us through the bridge.
    fn in_process(&self) -> bool {
        false
    }

    /// Directories in the home and programs on `PATH` that show that the agent is installed.
    fn footprint(&self) -> (&'static [&'static str], &'static [&'static str]);

    /// Environment that the agent gives its hooks and servers.
    fn env(&self, _site: &Site<'_>) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    /// `None` when the agent has no such event or tool.
    fn native(&self, site: &Site<'_>, event: &Event) -> Option<Native>;

    /// Reads the output of the hook process. Panics when the agent could not read it.
    fn effect(&self, event: &Event, output: &Finished) -> Effect;
}
