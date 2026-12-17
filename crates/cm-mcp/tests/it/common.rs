//! A fake agent, a project in a temporary home, and a client for the server and the bridge.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, PipeWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cm_core::adapter::{Adapter, Env};
use cm_core::agent::{AgentId, AgentProfile, Capabilities, CompactionDelivery, ReplaceScope};
use cm_core::config::Config;
use cm_core::event::{HookEffects, HookEvent, HostReply, Payload, ToolCall, ToolKind, ToolOutcome, Verdict};
use cm_core::exec::{ApprovedExec, ExecOutcome, ExitKind, Language, Runner, SandboxStatus, Tier};
use cm_core::fakes::{FakeFetcher, FakeOps, FakePolicy, FakeRunner, MemStore, MemStores};
use cm_core::policy::UserRule;
use cm_core::project::Project;
use cm_core::services::Services;
use cm_core::store::{
    Committed, Cursor, Event, EventKind, Filter, Format, Health, Purge, Purged, Scope, SearchPage, SourceId,
    Store, StoredRecording, Stores, TextPage, TimelineRow, UsageReport, WriteBatch,
};
use cm_core::{CancelToken, Error, RequestCtx, Result, SessionId};
use cm_mcp::{HookHandler, ToolReply, call_tool, serve, serve_bridge};
use serde_json::{Value, json};

pub const CAP: usize = cm_core::consts::OUTPUT_CAP;

static PROFILE: AgentProfile = AgentProfile {
    id: AgentId::ClaudeCode,
    label: "Fake",
    tool_prefix: "mcp__cm__",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        deny: true,
        ask: false,
        rewrite: false,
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
};

/// Reads the project from `FAKE_CWD`, the session from `FAKE_SESSION`, and memory from `memory` in the home and in the worktree.
pub struct FakeAdapter;

impl Adapter for FakeAdapter {
    fn profile(&self) -> &'static AgentProfile {
        &PROFILE
    }

    fn decode(&self, raw: &Value, env: &Env) -> Result<Option<HookEvent>> {
        let text = |k: &str| raw[k].as_str().unwrap_or_default().to_owned();
        let call = ToolCall {
            host_name: "Bash".to_owned(),
            kind: ToolKind::Other,
            input: raw["payload"].clone(),
        };
        let payload = match raw["name"].as_str() {
            Some("prompt") => Payload::Prompt {
                text: raw["payload"]["text"].as_str().unwrap_or_default().to_owned(),
            },
            Some("tool_call") => Payload::PreTool { call },
            Some("tool_result") => Payload::PostTool {
                call,
                result: ToolOutcome {
                    text: String::new(),
                    text_only: true,
                    is_error: false,
                    exit_code: None,
                    raw: Value::Null,
                    cut: None,
                },
            },
            Some("broken") => return Err(Error::invalid("cannot decode")),
            _ => return Ok(None),
        };
        Ok(Some(HookEvent {
            session: SessionId::new(text("session")),
            cwd: env.cwd.clone(),
            call_id: None,
            subagent: None,
            payload,
        }))
    }

    fn encode(&self, _event: &HookEvent, _effects: &HookEffects) -> HostReply {
        HostReply::default()
    }

    fn server_cwd(&self, env: &Env, workspace_flag: Option<&Path>) -> Result<PathBuf> {
        Ok(workspace_flag.map_or_else(|| env.cwd.clone(), Path::to_path_buf))
    }

    fn server_session(&self, env: &Env) -> Option<String> {
        env.var("FAKE_SESSION").map(str::to_owned)
    }

    fn user_rules(&self, _env: &Env, _worktree: &Path) -> Result<Vec<UserRule>> {
        Ok(Vec::new())
    }

    fn memory_files(&self, env: &Env, worktree: &Path) -> Vec<PathBuf> {
        [env.home.as_path(), worktree]
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir.join("memory")).ok())
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect()
    }

    fn instruction_roots(&self, _env: &Env, _worktree: &Path) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// Code that starts with `block` runs until it is cancelled, and code that starts with `gather` waits until four runs
/// were active at once. Everything else echoes, like `FakeRunner`.
#[derive(Default)]
pub struct Runs {
    pub fake: FakeRunner,
    pub ctxs: Mutex<Vec<RequestCtx>>,
    pub active: Mutex<(usize, usize)>,
}

impl Runs {
    pub fn started(&self) -> usize {
        self.fake.seen.lock().unwrap().len()
    }

    fn gather(&self, n: usize) {
        let until = Instant::now() + Duration::from_secs(5);
        while self.active.lock().unwrap().1 < n && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn wait_started(&self, n: usize) {
        let until = Instant::now() + Duration::from_secs(5);
        while self.started() < n {
            assert!(
                Instant::now() < until,
                "only {} of {n} runs started",
                self.started()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Runner for Runs {
    fn run(&self, ctx: &RequestCtx, exec: &ApprovedExec, cancel: &CancelToken) -> Result<ExecOutcome> {
        {
            let mut active = self.active.lock().unwrap();
            active.0 += 1;
            active.1 = active.1.max(active.0);
        }
        self.ctxs.lock().unwrap().push(ctx.clone());
        let code = exec.request().code.clone();
        let outcome = if code.starts_with("fail to start") {
            Err(Error::new(
                cm_core::error::Code::NoRuntime,
                "ruby is not installed",
            ))
        } else if code.starts_with("block") {
            self.fake.seen.lock().unwrap().push(exec.clone());
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut outcome = FakeRunner::outcome(0, "partial output\n", "");
            outcome.exit = ExitKind::Cancelled;
            Ok(outcome)
        } else {
            if code.starts_with("gather") {
                self.gather(4);
            }
            self.fake.run(ctx, exec, cancel)
        };
        self.active.lock().unwrap().0 -= 1;
        outcome
    }

    fn probe(&self, ctx: &RequestCtx) -> SandboxStatus {
        self.fake.probe(ctx)
    }

    fn runtime(&self, language: Language) -> Option<PathBuf> {
        self.fake.runtime(language)
    }
}

/// A store that cannot be opened.
pub struct BrokenStores;

impl Stores for BrokenStores {
    fn open(&self, _project: &Project) -> Result<Arc<dyn Store>> {
        Err(Error::new(
            cm_core::error::Code::DbCorrupt,
            "the file is not a database",
        ))
    }
}

/// Passes everything on and remembers what matters here: each commit, index steps and the close.
struct WatchedStores {
    stores: Arc<MemStores>,
    seen: Arc<Seen>,
}

#[derive(Default)]
pub struct Seen {
    pub commits: Mutex<Vec<WriteBatch>>,
    /// Bytes that still wait for their index.
    pub pending: AtomicU64,
    pub closed: AtomicBool,
}

struct WatchedStore {
    store: Arc<dyn Store>,
    seen: Arc<Seen>,
}

impl Stores for WatchedStores {
    fn open(&self, project: &Project) -> Result<Arc<dyn Store>> {
        Ok(Arc::new(WatchedStore {
            store: self.stores.open(project)?,
            seen: self.seen.clone(),
        }))
    }
}

impl Store for WatchedStore {
    fn commit(&self, ctx: &RequestCtx, batch: WriteBatch) -> Result<Committed> {
        self.seen.commits.lock().unwrap().push(batch.clone());
        self.store.commit(ctx, batch)
    }
    fn index_pending(&self, max_bytes: u64) -> Result<u64> {
        let left = self.seen.pending.load(Ordering::SeqCst).saturating_sub(max_bytes);
        self.seen.pending.store(left, Ordering::SeqCst);
        Ok(left)
    }
    /// Says that `tpyo` was read as `typo`.
    fn search(
        &self,
        ctx: &RequestCtx,
        query: &str,
        filter: &Filter,
        offset: u64,
        limit: usize,
    ) -> Result<SearchPage> {
        let used = query.replace("tpyo", "typo");
        let mut page = self.store.search(ctx, &used, filter, offset, limit)?;
        if used != query {
            page.corrected = vec![("tpyo".to_owned(), "typo".to_owned())];
        }
        Ok(page)
    }
    fn excerpt(&self, text: &str, format: Format, query: &str, budget: usize) -> String {
        self.store.excerpt(text, format, query, budget)
    }
    fn find_source(&self, ctx: &RequestCtx, filter: &Filter) -> Result<Option<SourceId>> {
        self.store.find_source(ctx, filter)
    }
    fn read(&self, ctx: &RequestCtx, source: SourceId, offset: u64, max: usize) -> Result<TextPage> {
        self.store.read(ctx, source, offset, max)
    }
    fn timeline(
        &self,
        ctx: &RequestCtx,
        filter: &Filter,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Vec<TimelineRow>> {
        self.store.timeline(ctx, filter, after, limit)
    }
    fn event(&self, seq: i64) -> Result<Option<Event>> {
        self.store.event(seq)
    }
    fn session_events(&self, session: &SessionId) -> Result<Vec<Event>> {
        self.store.session_events(session)
    }
    fn search_events(
        &self,
        ctx: &RequestCtx,
        query: &str,
        scope: Scope,
        kinds: &[EventKind],
        limit: usize,
    ) -> Result<Vec<Event>> {
        self.store.search_events(ctx, query, scope, kinds, limit)
    }
    fn take_compaction_pending(&self, session: &SessionId) -> Result<bool> {
        self.store.take_compaction_pending(session)
    }
    fn recall_state(&self, session: &SessionId) -> Result<(bool, Vec<i64>)> {
        self.store.recall_state(session)
    }
    fn lost_bet(&self, session: &SessionId, key: &str) -> Result<bool> {
        self.store.lost_bet(session, key)
    }
    fn purge(&self, ctx: &RequestCtx, what: Purge) -> Result<Purged> {
        self.store.purge(ctx, what)
    }
    fn usage(&self, ctx: &RequestCtx) -> Result<UsageReport> {
        self.store.usage(ctx)
    }
    fn health(&self, deep: bool) -> Result<Health> {
        self.store.health(deep)
    }
    fn recordings(&self, limit: usize) -> Result<Vec<StoredRecording>> {
        self.store.recordings(limit)
    }
    fn close(&self) {
        self.seen.closed.store(true, Ordering::SeqCst);
    }
}

pub struct World {
    /// Removed with the world.
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub stores: Arc<MemStores>,
    pub runs: Arc<Runs>,
    pub services: Services,
    pub env: Env,
}

impl World {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("app");
        std::fs::create_dir_all(root.join(".git/objects")).unwrap();
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let stores = Arc::new(MemStores::default());
        let runs = Arc::new(Runs::default());
        let services = Services {
            home: base.join("data"),
            config: Arc::new(Config::default()),
            adapter: Arc::new(FakeAdapter),
            stores: stores.clone(),
            policy: Arc::new(FakePolicy::default()),
            runner: runs.clone(),
            fetcher: Arc::new(FakeFetcher::default()),
            ops: Arc::new(FakeOps::default()),
        };
        let env = Env {
            vars: [("FAKE_SESSION".to_owned(), "main".to_owned())].into(),
            cwd: root.clone(),
            home: base.join("home"),
        };
        Self {
            _dir: dir,
            root,
            stores,
            runs,
            services,
            env,
        }
    }

    pub fn watch(&mut self) -> Arc<Seen> {
        let watched = WatchedStores {
            stores: self.stores.clone(),
            seen: Arc::default(),
        };
        let seen = watched.seen.clone();
        self.services.stores = Arc::new(watched);
        seen
    }

    pub fn project(&self) -> Project {
        Project::resolve(&self.root, &self.services.home).unwrap()
    }

    pub fn store(&self) -> Arc<MemStore> {
        self.stores.get(&self.project())
    }

    pub fn ctx(&self) -> RequestCtx {
        RequestCtx::new(AgentId::ClaudeCode, self.project(), SessionId::new("main"), 1_000)
    }

    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    pub fn call_as(&self, ctx: &RequestCtx, tool: &str, args: Value) -> ToolReply {
        let reply = call_tool(&self.services, ctx, tool, &args);
        check_size(&reply.blocks);
        reply
    }

    pub fn call(&self, tool: &str, args: Value) -> ToolReply {
        self.call_as(&self.ctx(), tool, args)
    }

    /// The one block of a reply that must succeed.
    pub fn ok(&self, tool: &str, args: Value) -> String {
        let reply = self.call(tool, args);
        assert!(!reply.is_error, "{:?}", reply.blocks);
        reply.blocks.join("\n")
    }

    /// The one line of a reply that must fail.
    pub fn err(&self, tool: &str, args: Value) -> String {
        let reply = self.call(tool, args.clone());
        assert!(reply.is_error, "{tool} {args}: {:?}", reply.blocks);
        assert_eq!(reply.blocks.len(), 1);
        assert_eq!(reply.blocks[0].lines().count(), 1, "{:?}", reply.blocks);
        reply.blocks[0].clone()
    }

    pub fn serve(&self) -> Client {
        let (services, env) = (self.services.clone(), self.env.clone());
        Client::start(move |input, output| serve(services, &env, None, BufReader::new(input), output))
    }

    pub fn bridge(&self, hook: HookHandler) -> Client {
        let (services, env) = (self.services.clone(), self.env.clone());
        Client::start(move |input, output| serve_bridge(services, &env, hook, BufReader::new(input), output))
    }
}

pub fn check_size(blocks: &[String]) {
    let bytes: usize = blocks.iter().map(String::len).sum();
    assert!(bytes <= CAP, "a reply of {bytes} bytes");
}

/// The arguments of the first `<tool>({...})` after `mark`, to prove that a named call works as it is.
pub fn named_call(text: &str, mark: &str, tool: &str) -> Value {
    let rest = &text[text.find(mark).unwrap_or_else(|| panic!("no `{mark}` in {text}"))..];
    let start = format!("mcp__cm__{tool}(");
    let at = rest
        .find(&start)
        .unwrap_or_else(|| panic!("no call of {tool} in {rest}"));
    let mut args = serde_json::Deserializer::from_str(&rest[at + start.len()..]).into_iter::<Value>();
    args.next().unwrap().unwrap()
}

pub struct Client {
    input: Option<PipeWriter>,
    lines: Receiver<String>,
    waiting: VecDeque<Value>,
    done: Receiver<(Result<()>, Instant)>,
}

impl Client {
    fn start(serve: impl FnOnce(std::io::PipeReader, PipeWriter) -> Result<()> + Send + 'static) -> Self {
        let (from_client, input) = std::io::pipe().unwrap();
        let (output, to_client) = std::io::pipe().unwrap();
        let (end, done) = channel();
        std::thread::spawn(move || {
            let result = serve(from_client, to_client);
            let _ = end.send((result, Instant::now()));
        });
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(std::result::Result::ok) {
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Self {
            input: Some(input),
            lines,
            waiting: VecDeque::new(),
            done,
        }
    }

    pub fn raw(&mut self, bytes: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(bytes).unwrap();
        input.write_all(b"\n").unwrap();
    }

    pub fn send(&mut self, message: &Value) {
        self.raw(message.to_string().as_bytes());
    }

    pub fn line(&self) -> String {
        self.lines
            .recv_timeout(Duration::from_secs(5))
            .expect("a message")
    }

    pub fn recv(&mut self) -> Value {
        let message = self.waiting.pop_front();
        message.unwrap_or_else(|| serde_json::from_str(&self.line()).unwrap())
    }

    /// The reply with this id. Others are kept for later.
    pub fn reply(&mut self, id: impl Into<Value>) -> Value {
        let id = id.into();
        if let Some(at) = self.waiting.iter().position(|m| m["id"] == id) {
            return self.waiting.remove(at).unwrap();
        }
        loop {
            let message: Value = serde_json::from_str(&self.line()).unwrap();
            if message["id"] == id {
                return message;
            }
            self.waiting.push_back(message);
        }
    }

    pub fn silent_for(&self, time: Duration) -> bool {
        self.waiting.is_empty() && self.lines.recv_timeout(time).is_err()
    }

    /// MCP request without metadata.
    pub fn request(&mut self, id: i64, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
    }

    pub fn call(&mut self, id: i64, tool: &str, args: Value) {
        self.request(id, "tools/call", json!({ "name": tool, "arguments": args }));
    }

    pub fn close_input(&mut self) -> Instant {
        self.input = None;
        Instant::now()
    }

    /// Wait until the server function returned.
    pub fn ended(&self) -> Instant {
        let (result, at) = self.done.recv_timeout(Duration::from_secs(5)).expect("an end");
        result.unwrap();
        at
    }
}

pub fn verdict(verdict: Verdict) -> HookEffects {
    HookEffects {
        verdict,
        inject: None,
    }
}

pub fn outcome(exit: ExitKind, stdout: &str, stderr: &str) -> ExecOutcome {
    ExecOutcome {
        exit,
        tier: Tier::Bwrap,
        ..FakeRunner::outcome(0, stdout, stderr)
    }
}
