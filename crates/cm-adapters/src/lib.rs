//! One adapter per agent. Adapters translate and decide nothing.

mod classify;
mod codex;
mod cut;
mod decode;
mod encode;
mod files;
mod outcome;
mod paths;
mod rules;
mod subagent;
mod table;
mod wire;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cm_core::adapter::{Adapter, Env};
use cm_core::agent::AgentProfile;
use cm_core::event::{HookEffects, HookEvent, HostReply};
use cm_core::policy::UserRule;
use cm_core::{AgentId, Result};
use serde_json::Value;

/// The adapter for an agent.
pub fn adapter(agent: AgentId) -> Arc<dyn Adapter> {
    Arc::new(Host(table::profile(agent)))
}

pub fn profile(agent: AgentId) -> &'static AgentProfile {
    table::profile(agent)
}

/// All agents share this type. They differ in their table row and in the formats that the modules select by it.
struct Host(&'static AgentProfile);

impl Adapter for Host {
    fn profile(&self) -> &'static AgentProfile {
        self.0
    }

    fn for_event(&self, raw: &Value) -> Option<Arc<dyn Adapter>> {
        let sender = wire::sender(self.0.id, raw);
        (sender != self.0.id).then(|| Arc::new(Self(table::profile(sender))) as Arc<dyn Adapter>)
    }

    fn decode(&self, raw: &Value, env: &Env) -> Result<Option<HookEvent>> {
        decode::decode(self.0, raw, env)
    }

    fn encode(&self, event: &HookEvent, effects: &HookEffects) -> HostReply {
        encode::encode(self.0, event, effects)
    }

    fn server_cwd(&self, env: &Env, workspace_flag: Option<&Path>) -> Result<PathBuf> {
        paths::server_cwd(self.0, env, workspace_flag)
    }

    fn server_session(&self, env: &Env) -> Option<String> {
        paths::server_session(self.0.id, env)
    }

    fn user_rules(&self, env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
        rules::user_rules(self.0.id, env, worktree)
    }

    fn memory_files(&self, env: &Env, worktree: &Path) -> Vec<PathBuf> {
        paths::memory_files(self.0.id, env, worktree)
    }

    fn instruction_roots(&self, env: &Env, worktree: &Path) -> Vec<PathBuf> {
        paths::instruction_roots(self.0.id, env, worktree)
    }
}
