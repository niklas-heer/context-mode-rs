//! Authorization and policy.
//!
//! Two layers. [`Gate`] is the floor: it checks the **original** input against mandatory rules, and no policy can
//! weaken it. [`PolicyEngine`] runs the Morrow policy on **redacted facts**. Order in every path: gate, redact,
//! policy. The same gate guards host tool calls, `ctx_execute`, each `ctx_batch` command, background jobs,
//! rewritten commands and the shell wrapper.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::AgentProfile;
use crate::context::RequestCtx;
use crate::error::Result;
use crate::event::{Route, ToolCall, ToolOutcome};
use crate::exec::{ApprovedExec, ExecRequest};

/// A permission rule from the user's agent settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRule {
    pub effect: RuleEffect,
    /// Canonical tool the rule is about.
    pub tool: RuleTool,
    /// The pattern inside the parentheses, in the agent's syntax. `None` covers every call of the tool.
    pub pattern: Option<String>,
    /// Directory that relative patterns are resolved against.
    pub base: PathBuf,
    /// The settings file, for messages.
    pub origin: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEffect {
    Deny,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleTool {
    Shell,
    Read,
    Edit,
    Fetch,
    Search,
    /// Any other tool, by its host name.
    Named(String),
}

/// Result of the mandatory check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    Pass,
    Deny { reason: String },
    Ask { reason: String },
}

pub trait Gate: Send + Sync {
    /// Check a host tool call against the user's rules. `Err` means the rules could not be read.
    ///
    /// The hook treats `Err` as "continue", because the agent still applies its own rules to its own tools.
    fn check_call(&self, ctx: &RequestCtx, call: &ToolCall) -> Result<GateVerdict>;

    /// Check a run of ours. The result is the only thing a [`crate::exec::Runner`] accepts.
    ///
    /// Fails closed: if the rules cannot be read, the run is refused. A matching ask rule also refuses, because a
    /// tool call cannot ask; the message names the agent's own shell tool. Network or write access that was
    /// requested but not granted is `DENIED` with the config switch as the fix. It is never dropped silently.
    ///
    /// The recording also comes with a refusal by the policy.
    fn approve_exec(&self, ctx: &RequestCtx, request: ExecRequest) -> Decided<Result<ApprovedExec>>;

    /// Replace secrets. Runs before anything is stored, recorded, or handed to the policy.
    fn redact(&self, text: &str) -> Redacted;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    /// Number of secrets replaced.
    pub hits: usize,
}

/// What the policy wants before a tool runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum PreDecision {
    Allow,
    Deny { rule: String, reason: String },
    Ask { rule: String, reason: String },
}

/// What the policy wants with a tool result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum PostDecision {
    Keep,
    /// Store it and leave the result as it is.
    Store,
    /// Store it and show an excerpt of at most `budget` bytes.
    Replace {
        rule: String,
        budget: usize,
    },
}

/// Facts about a result that only the pipeline knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostContext {
    pub route: Route,
    /// The agent can replace this result.
    pub can_replace: bool,
    /// The result is an instruction or skill file.
    pub instruction_file: bool,
    /// The same command or file was replaced earlier in this session and then read back.
    pub lost_bet: bool,
}

/// Integer weights of the compaction state (CS-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weights {
    pub error: u32,
    pub decision: u32,
    pub prompt: u32,
    pub edit: u32,
    pub index: u32,
    pub half_life_turns: u32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            error: 900,
            decision: 700,
            prompt: 500,
            edit: 400,
            index: 200,
            half_life_turns: 4,
        }
    }
}

/// A decision with the recording that explains it. The caller commits the recording with its other rows.
#[derive(Debug, Clone, PartialEq)]
pub struct Decided<T> {
    pub value: T,
    pub recording: Option<Recording>,
}

impl<T> Decided<T> {
    pub const fn unrecorded(value: T) -> Self {
        Self {
            value,
            recording: None,
        }
    }
}

/// One recorded policy run. Holds only redacted data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recording {
    /// `pre_tool`, `post_tool`, `sandbox` or `weights`.
    pub entry: String,
    /// SHA-256 of the policy program. Its source and image are kept as long as a recording names it.
    pub program: String,
    /// Version of the Rust code that extracts facts.
    pub extractor: u32,
    /// Morrow transcript: arguments, limits, host calls, outcome, fuel, memory.
    pub transcript: String,
    /// The decision after the Rust floor was applied, as JSON.
    pub effective: String,
}

pub trait PolicyEngine: Gate {
    /// Never fails: on a trap the default policy decides (PO-4).
    fn pre_tool(
        &self,
        ctx: &RequestCtx,
        agent: &AgentProfile,
        route: Route,
        call: &ToolCall,
    ) -> Decided<PreDecision>;

    fn post_tool(
        &self,
        ctx: &RequestCtx,
        agent: &AgentProfile,
        call: &ToolCall,
        result: &ToolOutcome,
        post: PostContext,
    ) -> Decided<PostDecision>;

    fn weights(&self) -> Weights;

    fn status(&self) -> PolicyStatus;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyStatus {
    /// `default`, or the hash of the active user policy.
    pub active: String,
    /// Set when the active policy failed and the default decided.
    pub problem: Option<String>,
}
