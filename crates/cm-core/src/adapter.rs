//! The translation layer for one agent. No decisions are made behind this trait.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::agent::AgentProfile;
use crate::error::Result;
use crate::event::{HookEffects, HookEvent, HostReply};
use crate::policy::UserRule;

/// Process environment, passed in so tests control it.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub vars: BTreeMap<String, String>,
    pub cwd: PathBuf,
    /// The user's home directory.
    pub home: PathBuf,
}

impl Env {
    pub fn from_process() -> Result<Self> {
        Ok(Self {
            vars: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            cwd: std::env::current_dir()?,
            home: crate::project::user_home()?,
        })
    }

    pub fn var(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str).filter(|v| !v.is_empty())
    }
}

pub trait Adapter: Send + Sync {
    fn profile(&self) -> &'static AgentProfile;

    /// The adapter of another agent that this event really comes from, when two agents share one hook file
    /// (Copilot CLI and VS Code). `None` means this adapter is the right one.
    fn for_event(&self, _raw: &Value) -> Option<Arc<dyn Adapter>> {
        None
    }

    /// `None` for an event we do not handle. The hook then lets the agent continue.
    fn decode(&self, raw: &Value, env: &Env) -> Result<Option<HookEvent>>;

    /// Lower the effects to the agent's native reply. `Ask` becomes `Deny` and `Replace` becomes `Continue`
    /// where the agent has no such channel.
    fn encode(&self, event: &HookEvent, effects: &HookEffects) -> HostReply;

    /// The directory the MCP server works in, from the agent's one project source.
    fn server_cwd(&self, env: &Env, workspace_flag: Option<&Path>) -> Result<PathBuf>;

    /// The session id an MCP server process can learn from its environment.
    fn server_session(&self, env: &Env) -> Option<String>;

    /// Deny and ask rules from the user's own settings for this agent. Fails when a settings file exists but
    /// cannot be read, so that callers can refuse.
    fn user_rules(&self, env: &Env, worktree: &Path) -> Result<Vec<UserRule>>;

    /// Files of the agent's own memory, for `sort: "timeline"`.
    fn memory_files(&self, env: &Env, worktree: &Path) -> Vec<PathBuf>;

    /// Directories whose files are instructions or skills. A read of one is never replaced.
    fn instruction_roots(&self, env: &Env, worktree: &Path) -> Vec<PathBuf>;
}
