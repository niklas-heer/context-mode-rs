//! The gate, the Morrow policy engine, and the tools to change a policy safely.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cm_core::agent::AgentProfile;
use cm_core::config::Config;
use cm_core::event::{Route, ToolCall, ToolOutcome};
use cm_core::exec::{ApprovedExec, ExecRequest};
use cm_core::policy::{
    Decided, Gate, GateVerdict, PolicyEngine, PolicyStatus, PostContext, PostDecision, PreDecision, Redacted,
    UserRule, Weights,
};
use cm_core::store::StoredRecording;
use cm_core::{Error, RequestCtx, Result};
use serde::Serialize;

/// Reads the user's rules for a request. Called at most once per project and settings change.
pub type RuleSource = Box<dyn Fn(&RequestCtx) -> Result<Vec<UserRule>> + Send + Sync>;

pub struct Engine {
    _config: Arc<Config>,
    _rules: RuleSource,
}

impl Engine {
    /// Loads the active policy from `<home>/policy`, or the built-in one. Never fails: a broken policy falls back to
    /// the built-in one and shows in [`PolicyEngine::status`].
    pub fn load(_home: &Path, config: Arc<Config>, rules: RuleSource) -> Self {
        Self {
            _config: config,
            _rules: rules,
        }
    }
}

impl Gate for Engine {
    fn check_call(&self, _ctx: &RequestCtx, _call: &ToolCall) -> Result<GateVerdict> {
        Ok(GateVerdict::Pass)
    }

    fn approve_exec(&self, _ctx: &RequestCtx, _request: ExecRequest) -> Result<ApprovedExec> {
        Err(Error::internal("the policy is not built yet"))
    }

    fn redact(&self, text: &str) -> Redacted {
        Redacted {
            text: text.to_owned(),
            hits: 0,
        }
    }
}

impl PolicyEngine for Engine {
    fn pre_tool(
        &self,
        _ctx: &RequestCtx,
        _agent: &AgentProfile,
        _route: Route,
        _call: &ToolCall,
    ) -> Decided<PreDecision> {
        Decided {
            value: PreDecision::Allow,
            recording: None,
        }
    }

    fn post_tool(
        &self,
        _ctx: &RequestCtx,
        _agent: &AgentProfile,
        _call: &ToolCall,
        _result: &ToolOutcome,
        _post: PostContext,
    ) -> Decided<PostDecision> {
        Decided {
            value: PostDecision::Keep,
            recording: None,
        }
    }

    fn weights(&self) -> Weights {
        Weights::default()
    }

    fn status(&self) -> PolicyStatus {
        PolicyStatus {
            active: "default".to_owned(),
            problem: None,
        }
    }
}

/// The policy versions below `<home>/policy`. Behind `context-mode-rs policy …`.
pub struct Library {
    _dir: PathBuf,
}

/// Result of replaying or comparing recordings. Serialized for `--json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Impact {
    pub total: u64,
    pub unchanged: u64,
    pub changed: Vec<Changed>,
    /// Recordings that cannot be compared, with the reason.
    pub inconclusive: Vec<(i64, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub recording: i64,
    pub entry: String,
    /// One line that says what the call was.
    pub subject: String,
    pub before: String,
    pub after: String,
    /// The rule or host call where the two runs part.
    pub cause: String,
}

impl Impact {
    /// 0 nothing changed, 1 a decision changed, 2 some recordings are inconclusive and none changed.
    pub fn exit_code(&self) -> u8 {
        match (self.changed.is_empty(), self.inconclusive.is_empty()) {
            (false, _) => 1,
            (true, false) => 2,
            (true, true) => 0,
        }
    }
}

impl Library {
    pub fn new(home: &Path) -> Self {
        Self {
            _dir: home.join("policy"),
        }
    }

    /// Source of the built-in policy, as a starting point for `policy init`.
    pub fn default_source() -> &'static str {
        ""
    }

    /// Compile `file` against the host contract and run its tests.
    pub fn check(&self, _file: &Path) -> Result<String> {
        Err(Error::internal("the policy is not built yet"))
    }

    /// Check, store by hash and make active. Returns the hash.
    pub fn activate(&self, _file: &Path) -> Result<String> {
        Err(Error::internal("the policy is not built yet"))
    }

    /// Make the previous version active. Returns its hash, or `default`.
    pub fn rollback(&self) -> Result<String> {
        Err(Error::internal("the policy is not built yet"))
    }

    /// Run recordings against the program that made them.
    pub fn replay(&self, _recordings: &[StoredRecording]) -> Result<Impact> {
        Err(Error::internal("the policy is not built yet"))
    }

    /// Run recordings against `file`. Calls no tool and changes nothing.
    pub fn impact(&self, _file: &Path, _recordings: &[StoredRecording]) -> Result<Impact> {
        Err(Error::internal("the policy is not built yet"))
    }

    /// One recording for people: input, host calls, decision, rule, fuel.
    pub fn inspect(&self, _recording: &StoredRecording) -> Result<String> {
        Err(Error::internal("the policy is not built yet"))
    }

    /// Remove versions that no recording needs and that are neither active nor previous.
    pub fn prune(&self, _used: &[String]) -> Result<usize> {
        Ok(0)
    }
}
