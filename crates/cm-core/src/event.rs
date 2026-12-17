//! Canonical hook events and replies. Adapters translate between these and each agent's own format.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::context::SessionId;

/// One decoded hook event.
#[derive(Debug, Clone, PartialEq)]
pub struct HookEvent {
    pub session: SessionId,
    /// The directory named by the agent's one project source.
    pub cwd: std::path::PathBuf,
    pub call_id: Option<String>,
    /// Present only for a call made inside a subagent.
    pub subagent: Option<Subagent>,
    pub payload: Payload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub id: String,
    pub kind: Option<String>,
    pub route: Route,
}

/// How the caller can get stored output back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// It can call our tools.
    Tools,
    /// It has a shell but not our tools. The alternative is a `context-mode-rs` command line.
    Shell,
    /// It can only read files. The alternative is a ranged read.
    Read,
    /// It has no way back, so its output stays whole.
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    SessionStart { source: StartSource },
    Prompt { text: String },
    PreTool { call: ToolCall },
    PostTool { call: ToolCall, result: ToolOutcome },
    PreCompact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartSource {
    Startup,
    Resume,
    Clear,
    Compact,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The name exactly as the agent sent it.
    pub host_name: String,
    pub kind: ToolKind,
    /// The input exactly as the agent sent it.
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolKind {
    Shell {
        command: String,
        description: Option<String>,
    },
    /// `bounded` is true when the call sets an offset or a limit.
    Read {
        path: String,
        bounded: bool,
    },
    Search {
        pattern: String,
        path: Option<String>,
    },
    Fetch {
        url: String,
    },
    Edit {
        paths: Vec<String>,
    },
    /// One of our nine tools, by bare name.
    Own {
        tool: String,
    },
    ForeignMcp {
        server: String,
        tool: String,
    },
    /// The agent's tool for asking the user a question.
    Question,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    /// All text of the result, joined in the order the model would see it.
    pub text: String,
    /// False when the result holds images or other parts that text cannot stand for.
    pub text_only: bool,
    pub is_error: bool,
    pub exit_code: Option<i32>,
    /// The native result, so the adapter can keep its other fields in a replacement.
    pub raw: Value,
    /// Set when the agent shortened the text before its hook ran.
    pub cut: Option<Box<Cut>>,
}

/// Where an agent keeps the whole output of a command whose text it shortened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    /// `None` when the agent names no file, or one where it does not keep such files. Its name then proves nothing.
    pub file: Option<PathBuf>,
    /// Bytes in the file, when the agent says it.
    pub size: Option<u64>,
    /// The part of the text that is also in the file.
    pub shown: String,
    pub part: Part,
    /// Text of the result that is not in the file and belongs behind it.
    pub rest: String,
}

/// Which part of a long output an agent shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Start,
    End,
}

/// What the pipeline wants. The adapter lowers it to what the agent supports.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HookEffects {
    pub verdict: Verdict,
    /// Context for the model, framed as data.
    pub inject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Verdict {
    #[default]
    Continue,
    Deny {
        reason: String,
    },
    Ask {
        reason: String,
    },
    Rewrite {
        input: Value,
    },
    /// Replace the result text. Keeps the native metadata.
    Replace {
        text: String,
    },
}

/// Bytes for the agent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostReply {
    pub stdout: String,
    pub stderr: String,
    pub exit: u8,
}
