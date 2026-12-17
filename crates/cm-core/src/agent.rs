//! The eleven agents and what each one can do. The table itself lives in `cm-adapters`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentId {
    ClaudeCode,
    Codex,
    Gemini,
    Qwen,
    CopilotCli,
    #[serde(rename = "vscode")]
    VsCode,
    Kiro,
    #[serde(rename = "zcode")]
    ZCode,
    Pi,
    Omp,
    #[serde(rename = "opencode")]
    OpenCode,
}

impl AgentId {
    pub const ALL: [Self; 11] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Gemini,
        Self::Qwen,
        Self::CopilotCli,
        Self::VsCode,
        Self::Kiro,
        Self::ZCode,
        Self::Pi,
        Self::Omp,
        Self::OpenCode,
    ];

    /// The value of `--agent`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Qwen => "qwen",
            Self::CopilotCli => "copilot-cli",
            Self::VsCode => "vscode",
            Self::Kiro => "kiro",
            Self::ZCode => "zcode",
            Self::Pi => "pi",
            Self::Omp => "omp",
            Self::OpenCode => "opencode",
        }
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s).ok_or_else(|| {
            let known = Self::ALL.map(Self::as_str).join(", ");
            Error::invalid(format!("unknown agent `{s}`. Known agents: {known}"))
        })
    }
}

/// Which tool results an agent lets a hook replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceScope {
    None,
    /// Only results of MCP tools (Codex).
    McpOnly,
    All,
}

/// How the state block reaches the model after a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionDelivery {
    /// In the reply to session start with source `compact`.
    SessionStart,
    /// The compaction event sets a flag and the next prompt delivers the block once.
    NextPrompt,
    /// The agent gives no compaction signal.
    Unsupported,
}

/// What the agent's hook channel can express.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub replace: ReplaceScope,
    pub deny: bool,
    pub ask: bool,
    pub rewrite: bool,
    pub inject: bool,
    pub compaction: CompactionDelivery,
}

/// One row of the agent table. Data only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentProfile {
    pub id: AgentId,
    /// Name shown to people.
    pub label: &'static str,
    /// Text in front of `ctx_execute` in the name the model calls, for example `mcp__context-mode-rs__`.
    pub tool_prefix: &'static str,
    pub capabilities: Capabilities,
    /// The agent's own names for its tools, as they arrive in hook events.
    pub shell_tools: &'static [&'static str],
    pub read_tools: &'static [&'static str],
    pub search_tools: &'static [&'static str],
    pub fetch_tools: &'static [&'static str],
    pub edit_tools: &'static [&'static str],
    pub question_tools: &'static [&'static str],
    /// Whether the agent's JavaScript host loads our shim instead of an MCP server and command hooks.
    pub in_process: bool,
}

impl AgentProfile {
    /// The name the model uses for one of our tools.
    pub fn tool_name(&self, tool: &str) -> String {
        format!("{}{tool}", self.tool_prefix)
    }
}
