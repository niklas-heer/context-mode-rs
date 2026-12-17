//! A hook with real projects in temporary directories and the in-memory parts of `cm_core::fakes`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cm_core::adapter::{Adapter, Env};
use cm_core::agent::{AgentProfile, Capabilities, CompactionDelivery, ReplaceScope};
use cm_core::context::SessionId;
use cm_core::event::{
    HookEffects, HookEvent, HostReply, Payload, Route, Subagent, ToolCall, ToolKind, ToolOutcome, Verdict,
};
use cm_core::exec::{ApprovedExec, ExecRequest};
use cm_core::fakes::{FakeFetcher, FakeOps, FakePolicy, FakeRunner, MemStore, MemStores};
use cm_core::policy::{
    Decided, Gate, GateVerdict, PolicyEngine, PolicyStatus, PostContext, PostDecision, PreDecision,
    Recording, Redacted, UserRule, Weights,
};
use cm_core::project::Project;
use cm_core::services::Services;
use cm_core::store::{
    Committed, Cursor, Event, EventKind, Filter, Format, Health, Purge, Purged, Scope, SearchPage, SourceId,
    Store, StoredRecording, Stores, TextPage, TimelineRow, UsageReport, WriteBatch,
};
use cm_core::{AgentId, Error, RequestCtx, Result};
use serde_json::{Value, json};

pub const ALL: Capabilities = Capabilities {
    replace: ReplaceScope::All,
    deny: true,
    ask: true,
    rewrite: false,
    inject: true,
    compaction: CompactionDelivery::SessionStart,
};

/// The table row of a made-up agent with these abilities.
pub fn agent(id: AgentId, capabilities: Capabilities) -> &'static AgentProfile {
    Box::leak(Box::new(AgentProfile {
        id,
        label: "Test",
        tool_prefix: "mcp__cm__",
        capabilities,
        shell_tools: &["Bash"],
        read_tools: &["Read"],
        search_tools: &[],
        fetch_tools: &[],
        edit_tools: &[],
        question_tools: &[],
        in_process: false,
    }))
}

/// Reads `{"prompt": …}` events and writes its reply as debug text. The native formats are tested in `cm-adapters`.
pub struct PlainAdapter {
    pub profile: &'static AgentProfile,
    pub roots: Vec<PathBuf>,
    /// Takes over events that have `"from": "other"`.
    pub other: Option<&'static AgentProfile>,
}

impl Adapter for PlainAdapter {
    fn profile(&self) -> &'static AgentProfile {
        self.profile
    }

    fn for_event(&self, raw: &Value) -> Option<Arc<dyn Adapter>> {
        let profile = self.other.filter(|_| raw["from"] == "other")?;
        Some(Arc::new(Self {
            profile,
            roots: Vec::new(),
            other: None,
        }))
    }

    fn decode(&self, raw: &Value, _env: &Env) -> Result<Option<HookEvent>> {
        let cwd = raw["cwd"].as_str().ok_or_else(|| Error::invalid("no cwd"))?;
        Ok(raw["prompt"].as_str().map(|text| HookEvent {
            session: SessionId::new("s"),
            cwd: cwd.into(),
            call_id: None,
            subagent: None,
            payload: Payload::Prompt {
                text: text.to_owned(),
            },
        }))
    }

    fn encode(&self, _event: &HookEvent, effects: &HookEffects) -> HostReply {
        HostReply {
            stdout: format!("{} {:?}", self.profile.id, effects.verdict),
            ..HostReply::default()
        }
    }

    fn server_cwd(&self, env: &Env, _flag: Option<&Path>) -> Result<PathBuf> {
        Ok(env.cwd.clone())
    }

    fn server_session(&self, _env: &Env) -> Option<String> {
        None
    }

    fn user_rules(&self, _env: &Env, _worktree: &Path) -> Result<Vec<UserRule>> {
        Ok(Vec::new())
    }

    fn memory_files(&self, _env: &Env, _worktree: &Path) -> Vec<PathBuf> {
        Vec::new()
    }

    fn instruction_roots(&self, _env: &Env, _worktree: &Path) -> Vec<PathBuf> {
        self.roots.clone()
    }
}

/// Fixed answers, and a log of what each step was shown.
#[derive(Default)]
pub struct Spy {
    pub answers: FakePolicy,
    pub unreadable_rules: bool,
    pub records: bool,
    pub log: Mutex<Vec<String>>,
    pub post: Mutex<Vec<PostContext>>,
}

impl Spy {
    fn note(&self, step: &str, what: &impl std::fmt::Debug) {
        self.log.lock().unwrap().push(format!("{step} {what:?}"));
    }

    fn decided<T>(&self, entry: &str, value: T) -> Decided<T> {
        let recording = self.records.then(|| Recording {
            entry: entry.to_owned(),
            program: String::new(),
            extractor: 1,
            transcript: String::new(),
            effective: String::new(),
        });
        Decided { value, recording }
    }
}

impl Gate for Spy {
    fn check_call(&self, ctx: &RequestCtx, call: &ToolCall) -> Result<GateVerdict> {
        self.note("gate", &(&call.kind, &call.input));
        if self.unreadable_rules {
            return Err(Error::invalid("settings.json is broken"));
        }
        self.answers.check_call(ctx, call)
    }

    fn approve_exec(&self, ctx: &RequestCtx, request: ExecRequest) -> Decided<Result<ApprovedExec>> {
        self.answers.approve_exec(ctx, request)
    }

    fn redact(&self, text: &str) -> Redacted {
        self.answers.redact(text)
    }
}

impl PolicyEngine for Spy {
    fn pre_tool(
        &self,
        _: &RequestCtx,
        _: &AgentProfile,
        route: Route,
        call: &ToolCall,
    ) -> Decided<PreDecision> {
        self.note("policy", &(route, &call.kind, &call.input));
        self.decided("pre_tool", self.answers.pre.clone())
    }

    fn post_tool(
        &self,
        _: &RequestCtx,
        _: &AgentProfile,
        call: &ToolCall,
        result: &ToolOutcome,
        post: PostContext,
    ) -> Decided<PostDecision> {
        self.note("policy", &(&call.kind, &call.input, result));
        self.post.lock().unwrap().push(post);
        self.decided("post_tool", self.answers.post.clone())
    }

    fn weights(&self) -> Weights {
        Weights::default()
    }

    fn status(&self) -> PolicyStatus {
        self.answers.status()
    }
}

/// Opens nothing, and counts the attempts.
#[derive(Default)]
pub struct NoStores(pub Mutex<usize>);

impl Stores for NoStores {
    fn open(&self, _project: &Project) -> Result<Arc<dyn Store>> {
        *self.0.lock().unwrap() += 1;
        Err(Error::internal("the store is broken"))
    }
}

/// A store in which every replacement was read back. The in-memory store does not track that.
pub struct LostBets(pub Arc<MemStore>);

impl Stores for LostBets {
    fn open(&self, _project: &Project) -> Result<Arc<dyn Store>> {
        Ok(Arc::new(Self(Arc::clone(&self.0))))
    }
}

fn unused<T>() -> Result<T> {
    Err(Error::internal("not used here"))
}

impl Store for LostBets {
    fn commit(&self, ctx: &RequestCtx, batch: WriteBatch) -> Result<Committed> {
        self.0.commit(ctx, batch)
    }

    fn lost_bet(&self, session: &SessionId, key: &str) -> Result<bool> {
        Ok(session.as_str() == "s-1" && key == "shell:make")
    }

    fn excerpt(&self, text: &str, format: Format, query: &str, budget: usize) -> String {
        self.0.excerpt(text, format, query, budget)
    }

    fn index_pending(&self, _: u64) -> Result<u64> {
        unused()
    }

    fn search(&self, _: &RequestCtx, _: &str, _: &Filter, _: u64, _: usize) -> Result<SearchPage> {
        unused()
    }

    fn find_source(&self, _: &RequestCtx, _: &Filter) -> Result<Option<SourceId>> {
        unused()
    }

    fn read(&self, _: &RequestCtx, _: SourceId, _: u64, _: usize) -> Result<TextPage> {
        unused()
    }

    fn timeline(&self, _: &RequestCtx, _: &Filter, _: Option<Cursor>, _: usize) -> Result<Vec<TimelineRow>> {
        unused()
    }

    fn event(&self, _: i64) -> Result<Option<Event>> {
        unused()
    }

    fn session_events(&self, _: &SessionId) -> Result<Vec<Event>> {
        unused()
    }

    fn search_events(
        &self,
        _: &RequestCtx,
        _: &str,
        _: Scope,
        _: &[EventKind],
        _: usize,
    ) -> Result<Vec<Event>> {
        unused()
    }

    fn take_compaction_pending(&self, _: &SessionId) -> Result<bool> {
        unused()
    }

    fn recall_state(&self, _: &SessionId) -> Result<(bool, Vec<i64>)> {
        unused()
    }

    fn purge(&self, _: &RequestCtx, _: Purge) -> Result<Purged> {
        unused()
    }

    fn usage(&self, _: &RequestCtx) -> Result<UsageReport> {
        unused()
    }

    fn health(&self, _: bool) -> Result<Health> {
        unused()
    }

    fn recordings(&self, _: usize) -> Result<Vec<StoredRecording>> {
        unused()
    }

    fn close(&self) {}
}

pub struct World {
    _dir: tempfile::TempDir,
    pub app: PathBuf,
    pub home: PathBuf,
    pub spy: Arc<Spy>,
    pub stores: Arc<MemStores>,
    pub services: Services,
}

impl World {
    pub fn new(profile: &'static AgentProfile, spy: Spy) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (app, home) = (root.join("app"), root.join("home"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let (spy, stores) = (Arc::new(spy), Arc::new(MemStores::default()));
        let services = Services {
            home: home.join("data"),
            config: Arc::default(),
            adapter: Arc::new(PlainAdapter {
                profile,
                roots: vec![home.join("skills")],
                other: None,
            }),
            stores: Arc::<MemStores>::clone(&stores),
            policy: Arc::<Spy>::clone(&spy),
            runner: Arc::new(FakeRunner::default()),
            fetcher: Arc::new(FakeFetcher::default()),
            ops: Arc::new(FakeOps::default()),
        };
        Self {
            _dir: dir,
            app,
            home,
            spy,
            stores,
            services,
        }
    }

    pub fn event(&self, payload: Payload) -> HookEvent {
        HookEvent {
            session: SessionId::new("s-1"),
            cwd: self.app.clone(),
            call_id: Some("t-1".to_owned()),
            subagent: None,
            payload,
        }
    }

    pub fn handle(&self, event: &HookEvent) -> Result<HookEffects> {
        cm_hook::handle(&self.services, &self.env(), event, 1_000)
    }

    pub fn env(&self) -> Env {
        Env {
            cwd: self.app.clone(),
            home: self.home.clone(),
            ..Env::default()
        }
    }

    pub fn before(&self, call: ToolCall) -> Verdict {
        self.handle(&self.event(Payload::PreTool { call }))
            .unwrap()
            .verdict
    }

    pub fn after(&self, call: ToolCall, text: &str) -> Verdict {
        self.after_in(None, call, outcome(text))
    }

    pub fn after_in(&self, route: Option<Route>, call: ToolCall, result: ToolOutcome) -> Verdict {
        let mut event = self.event(Payload::PostTool { call, result });
        event.subagent = route.map(|route| Subagent {
            id: "a-1".to_owned(),
            kind: None,
            route,
        });
        self.handle(&event).unwrap().verdict
    }

    pub fn ctx(&self) -> RequestCtx {
        let project = Project::resolve(&self.app, &self.services.home).unwrap();
        RequestCtx::new(AgentId::ClaudeCode, project, SessionId::new("s-1"), 2_000)
    }

    pub fn store(&self) -> Arc<MemStore> {
        self.stores.get(&self.ctx().project)
    }
}

pub fn shell(command: &str) -> ToolCall {
    ToolCall {
        host_name: "Bash".to_owned(),
        kind: ToolKind::Shell {
            command: command.to_owned(),
            description: None,
        },
        input: json!({"command": command}),
    }
}

pub fn read(path: &str, bounded: bool) -> ToolCall {
    ToolCall {
        host_name: "Read".to_owned(),
        kind: ToolKind::Read {
            path: path.to_owned(),
            bounded,
        },
        input: json!({"file_path": path}),
    }
}

pub fn own(tool: &str) -> ToolCall {
    ToolCall {
        host_name: format!("mcp__cm__{tool}"),
        kind: ToolKind::Own {
            tool: tool.to_owned(),
        },
        input: json!({}),
    }
}

pub fn outcome(text: &str) -> ToolOutcome {
    ToolOutcome {
        text: text.to_owned(),
        text_only: true,
        is_error: false,
        exit_code: Some(0),
        raw: json!({"stdout": text}),
        cut: None,
    }
}
