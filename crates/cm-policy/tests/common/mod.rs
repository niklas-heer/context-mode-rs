//! Helpers for the tests. Every test has its own temporary home and worktree.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cm_core::agent::{AgentId, AgentProfile, Capabilities, CompactionDelivery, ReplaceScope};
use cm_core::config::Config;
use cm_core::context::SessionId;
use cm_core::event::{Route, ToolCall, ToolKind, ToolOutcome};
use cm_core::policy::{
    Decided, PolicyEngine as _, PostContext, PostDecision, PreDecision, RuleEffect, RuleTool, UserRule,
};
use cm_core::store::StoredRecording;
use cm_core::{RequestCtx, fakes};
use cm_policy::Engine;
use serde_json::Value;

pub struct World {
    pub home: tempfile::TempDir,
    pub work: tempfile::TempDir,
    pub config: Config,
    pub rules: Vec<UserRule>,
}

pub fn world() -> World {
    World {
        home: tempfile::tempdir().unwrap(),
        work: tempfile::tempdir().unwrap(),
        config: Config::default(),
        rules: Vec::new(),
    }
}

impl World {
    pub fn with_rules(rules: &[(RuleEffect, RuleTool, Option<&str>)]) -> Self {
        let mut world = world();
        for (effect, tool, pattern) in rules {
            world.rules.push(UserRule {
                effect: *effect,
                tool: tool.clone(),
                pattern: pattern.map(str::to_owned),
                base: world.dir(),
                origin: PathBuf::from("/settings/agent.json"),
            });
        }
        world
    }

    pub fn dir(&self) -> PathBuf {
        self.work.path().canonicalize().unwrap()
    }

    pub fn engine(&self) -> Engine {
        let rules = self.rules.clone();
        Engine::load(
            self.home.path(),
            Arc::new(self.config.clone()),
            Box::new(move |_| Ok(rules.clone())),
        )
    }

    pub fn ctx(&self) -> RequestCtx {
        let project = cm_core::project::Project {
            home: self.home.path().to_owned(),
            ..fakes::project(&self.dir()).unwrap()
        };
        RequestCtx::new(AgentId::ClaudeCode, project, SessionId::new("s"), 1)
    }

    pub fn file(&self, name: &str, bytes: usize) -> String {
        let path = self.dir().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "x".repeat(bytes)).unwrap();
        path.to_str().unwrap().to_owned()
    }

    pub fn policy(&self, name: &str, source: &str) -> PathBuf {
        let path = self.dir().join(name);
        std::fs::write(&path, source).unwrap();
        path
    }

    pub fn pre(&self, agent: &AgentProfile, route: Route, kind: ToolKind) -> PreDecision {
        self.engine()
            .pre_tool(&self.ctx(), agent, route, &call(kind))
            .value
    }

    pub fn post(&self, kind: ToolKind, text: &str, post: PostContext) -> Decided<PostDecision> {
        self.engine().post_tool(
            &self.ctx(),
            &agent(ReplaceScope::All),
            &call(kind),
            &outcome(text),
            post,
        )
    }
}

pub fn agent(replace: ReplaceScope) -> AgentProfile {
    AgentProfile {
        id: AgentId::ClaudeCode,
        label: "Test",
        tool_prefix: "mcp__cm__",
        capabilities: Capabilities {
            replace,
            deny: true,
            ask: true,
            rewrite: true,
            inject: true,
            compaction: CompactionDelivery::SessionStart,
        },
        shell_tools: &["Bash"],
        read_tools: &["Read"],
        search_tools: &["Grep"],
        fetch_tools: &["WebFetch"],
        edit_tools: &["Edit"],
        question_tools: &["Ask"],
        in_process: false,
    }
}

pub fn call(kind: ToolKind) -> ToolCall {
    let host_name = match &kind {
        ToolKind::Shell { .. } => "Bash".to_owned(),
        ToolKind::Read { .. } => "Read".to_owned(),
        ToolKind::Search { .. } => "Grep".to_owned(),
        ToolKind::Fetch { .. } => "WebFetch".to_owned(),
        ToolKind::Edit { .. } => "Edit".to_owned(),
        ToolKind::Own { tool } => format!("mcp__cm__{tool}"),
        ToolKind::ForeignMcp { server, tool } => format!("mcp__{server}__{tool}"),
        ToolKind::Question => "Ask".to_owned(),
        ToolKind::Other => "Other".to_owned(),
    };
    ToolCall {
        host_name,
        kind,
        input: Value::Null,
    }
}

pub fn shell(command: &str) -> ToolKind {
    ToolKind::Shell {
        command: command.to_owned(),
        description: None,
    }
}

pub fn read(path: &str, bounded: bool) -> ToolKind {
    ToolKind::Read {
        path: path.to_owned(),
        bounded,
    }
}

pub fn fetch(url: &str) -> ToolKind {
    ToolKind::Fetch { url: url.to_owned() }
}

pub fn outcome(text: &str) -> ToolOutcome {
    ToolOutcome {
        cut: None,
        text: text.to_owned(),
        text_only: true,
        is_error: false,
        exit_code: Some(0),
        raw: Value::Null,
    }
}

pub const REPLACEABLE: PostContext = PostContext {
    route: Route::Tools,
    can_replace: true,
    instruction_file: false,
    lost_bet: false,
};

/// Rule name and reason of a denial.
pub fn denial(decision: PreDecision) -> (String, String) {
    match decision {
        PreDecision::Deny { rule, reason } => (rule, reason),
        other => panic!("not denied: {other:?}"),
    }
}

pub fn rule_of(decision: &PreDecision) -> Option<&str> {
    match decision {
        PreDecision::Allow => None,
        PreDecision::Deny { rule, .. } | PreDecision::Ask { rule, .. } => Some(rule),
    }
}

pub fn stored<T>(id: i64, decided: Decided<T>) -> StoredRecording {
    StoredRecording {
        id,
        at_ms: 1,
        session: SessionId::new("s"),
        agent: AgentId::ClaudeCode,
        recording: decided.recording.expect("the run was recorded"),
    }
}

pub fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata().unwrap().permissions().mode() & 0o777
}
