//! Builds the parts and connects them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use cm_core::adapter::Env;
use cm_core::agent::AgentProfile;
use cm_core::config::Config;
use cm_core::consts::{HOME_ENV, NAME};
use cm_core::context::now_ms;
use cm_core::event::{Route, ToolCall, ToolOutcome};
use cm_core::exec::{ApprovedExec, ExecRequest, Runner};
use cm_core::policy::{
    Decided, Gate, GateVerdict, PolicyEngine, PolicyStatus, PostContext, PostDecision, PreDecision, Redacted,
    Weights,
};
use cm_core::project::{Project, data_home};
use cm_core::services::Services;
use cm_core::store::Stores;
use cm_core::{AgentId, Error, RequestCtx, Result, SessionId};
use cm_fetch::HttpFetcher;
use cm_policy::{Engine, RuleSource};
use cm_sandbox::Sandbox;
use cm_setup::Setup;
use cm_store::SqliteStores;

use crate::ops::LocalOps;

pub struct App {
    pub env: Env,
    pub home: PathBuf,
    binary: PathBuf,
    pub config: Arc<Config>,
    /// Why the defaults are in force and not the user's file.
    pub config_problem: Option<Error>,
    pub stores: Arc<SqliteStores>,
    pub policy: Arc<dyn PolicyEngine>,
    pub runner: Arc<dyn Runner>,
}

impl App {
    /// Every tool call starts a process that runs this, so it does nothing that a hook may not need.
    pub fn new() -> Result<Self> {
        Self::at(None)
    }

    /// With the data directory that setup wrote into an agent's entry. An agent may start without the variable.
    pub fn at(home: Option<PathBuf>) -> Result<Self> {
        Self::with_rules(home, |env, ctx| {
            let adapter = cm_adapters::adapter(ctx.agent);
            adapter.user_rules(env, &ctx.project.worktree)
        })
    }

    /// For a command line whose agent is not known: the rules of every agent count (EX-11).
    pub fn with_all_rules() -> Result<Self> {
        Self::with_rules(None, |env, ctx| {
            let mut rules = Vec::new();
            for agent in AgentId::ALL {
                rules.extend(cm_adapters::adapter(agent).user_rules(env, &ctx.project.worktree)?);
            }
            Ok(rules)
        })
    }

    fn with_rules(
        home: Option<PathBuf>,
        rules: impl Fn(&Env, &RequestCtx) -> Result<Vec<cm_core::policy::UserRule>> + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut env = Env::from_process()?;
        // `ctx_upgrade` writes the entries again, and they have to name the same directory.
        if let Some(home) = home.as_deref().and_then(Path::to_str) {
            env.vars.insert(HOME_ENV.to_owned(), home.to_owned());
        }
        let home = home.map_or_else(data_home, absolute)?;
        let binary = std::env::current_exe()
            .map_err(|e| Error::internal(format!("the path of {NAME} is not known: {e}")))?;
        let (config, config_problem) = match Config::load(&home) {
            Ok(config) => (config, None),
            Err(e) => (strict_config(), Some(e)),
        };
        let config = Arc::new(config);
        let rule_env = env.clone();
        Ok(Self {
            stores: Arc::new(SqliteStores::new(config.policy.clone())),
            policy: Arc::new(LazyPolicy::new(
                home.clone(),
                Arc::clone(&config),
                Box::new(move |ctx| rules(&rule_env, ctx)),
            )),
            runner: Arc::new(Sandbox::new(Arc::clone(&config), &binary)),
            env,
            home,
            binary,
            config,
            config_problem,
        })
    }

    pub fn services(&self, agent: AgentId) -> Services {
        self.services_with(agent, Arc::clone(&self.stores) as Arc<dyn Stores>)
    }

    pub fn services_with(&self, agent: AgentId, stores: Arc<dyn Stores>) -> Services {
        Services {
            home: self.home.clone(),
            config: Arc::clone(&self.config),
            adapter: cm_adapters::adapter(agent),
            ops: Arc::new(self.ops(Arc::clone(&stores))),
            stores,
            policy: Arc::clone(&self.policy),
            runner: Arc::clone(&self.runner),
            fetcher: Arc::new(HttpFetcher::new(Arc::clone(&self.config), &self.env.vars)),
        }
    }

    pub fn ops(&self, stores: Arc<dyn Stores>) -> LocalOps {
        let (env, home, binary) = (self.env.clone(), self.home.clone(), self.binary.clone());
        LocalOps {
            setup: LazyLock::new(Box::new(move || new_setup(env, home, &binary))),
            config_problem: self.config_problem.clone(),
            stores,
            policy: Arc::clone(&self.policy),
            runner: Arc::clone(&self.runner),
        }
    }

    pub fn setup(&self) -> Setup {
        new_setup(self.env.clone(), self.home.clone(), &self.binary)
    }

    /// The request of a command line in the current directory.
    pub fn request(&self, agent: AgentId) -> Result<RequestCtx> {
        let project = Project::resolve(&self.env.cwd, &self.home)?;
        let session = cm_adapters::adapter(agent)
            .server_session(&self.env)
            .map(SessionId::new)
            .unwrap_or_default();
        Ok(RequestCtx::new(agent, project, session, now_ms()))
    }
}

/// With a broken config file nothing extra is allowed, and nothing is recorded that the user may have switched off.
fn strict_config() -> Config {
    let mut config = Config::default();
    config.policy.record = false;
    config
}

/// Looks through `PATH`, so hooks never call this.
fn new_setup(env: Env, home: PathBuf, binary: &Path) -> Setup {
    Setup {
        binary: lasting_path(binary, env.var("PATH")),
        env,
        home,
    }
}

/// The path to write into agent configs. A link on `PATH` that leads here survives an update of what it points to.
fn lasting_path(binary: &Path, path: Option<&str>) -> PathBuf {
    let real = binary.canonicalize().ok();
    std::env::split_paths(path.unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(NAME))
        .find(|p| real.is_some() && p.canonicalize().ok() == real)
        .unwrap_or_else(|| binary.to_path_buf())
}

/// Loads the policy at the first question. Many hook events never ask one.
struct LazyPolicy(LazyLock<Engine, Box<dyn FnOnce() -> Engine + Send>>);

impl LazyPolicy {
    fn new(home: PathBuf, config: Arc<Config>, rules: RuleSource) -> Self {
        Self(LazyLock::new(Box::new(move || {
            Engine::load(&home, config, rules)
        })))
    }
}

impl Gate for LazyPolicy {
    fn check_call(&self, ctx: &RequestCtx, call: &ToolCall) -> Result<GateVerdict> {
        self.0.check_call(ctx, call)
    }

    fn approve_exec(&self, ctx: &RequestCtx, request: ExecRequest) -> Decided<Result<ApprovedExec>> {
        self.0.approve_exec(ctx, request)
    }

    fn redact(&self, text: &str) -> Redacted {
        self.0.redact(text)
    }
}

impl PolicyEngine for LazyPolicy {
    fn pre_tool(
        &self,
        ctx: &RequestCtx,
        agent: &AgentProfile,
        route: Route,
        call: &ToolCall,
    ) -> Decided<PreDecision> {
        self.0.pre_tool(ctx, agent, route, call)
    }

    fn post_tool(
        &self,
        ctx: &RequestCtx,
        agent: &AgentProfile,
        call: &ToolCall,
        result: &ToolOutcome,
        post: PostContext,
    ) -> Decided<PostDecision> {
        self.0.post_tool(ctx, agent, call, result, post)
    }

    fn weights(&self) -> Weights {
        self.0.weights()
    }

    fn status(&self) -> PolicyStatus {
        self.0.status()
    }
}

fn absolute(home: PathBuf) -> Result<PathBuf> {
    if home.is_absolute() {
        Ok(home)
    } else {
        Err(Error::invalid("--home must be an absolute path"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_on_the_path_is_preferred() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["v1", "bin", "other"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        let real = root.join("v1").join(NAME);
        std::fs::write(&real, "").unwrap();
        std::fs::write(root.join("other").join(NAME), "").unwrap();
        std::os::unix::fs::symlink(&real, root.join("bin").join(NAME)).unwrap();
        let path = std::env::join_paths([root.join("other"), root.join("bin")]).unwrap();
        assert_eq!(lasting_path(&real, path.to_str()), root.join("bin").join(NAME));
        assert_eq!(lasting_path(&real, None), real);
    }
}
