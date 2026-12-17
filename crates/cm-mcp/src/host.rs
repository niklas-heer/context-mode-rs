//! Who is asking. Built from the host's environment and request metadata, never from tool arguments.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cm_core::adapter::Env;
use cm_core::context::now_ms;
use cm_core::error::Code;
use cm_core::project::Project;
use cm_core::services::Services;
use cm_core::store::{Store, Stores};
use cm_core::{Error, RequestCtx, Result, SessionId};
use serde_json::Value;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Last {
    project: Option<Project>,
    session: Option<SessionId>,
}

/// The hook at session start may run this long before the host starts the server.
const START_SLACK_MS: i64 = 120_000;

pub struct Host {
    started_ms: i64,
    pub services: Services,
    pub env: Env,
    workspace: Option<PathBuf>,
    opened: Arc<Opened>,
    last: Mutex<Last>,
}

impl Host {
    pub fn new(mut services: Services, env: Env, workspace: Option<PathBuf>) -> Self {
        let opened = Arc::new(Opened {
            inner: Arc::clone(&services.stores),
            seen: Mutex::default(),
        });
        services.stores = Arc::clone(&opened) as Arc<dyn Stores>;
        Self {
            started_ms: now_ms(),
            services,
            env,
            workspace,
            opened,
            last: Mutex::default(),
        }
    }

    pub fn close_stores(&self) {
        for store in lock(&self.opened.seen).values() {
            store.close();
        }
    }

    /// Context of an MCP call. `meta` is the `_meta` object of the request.
    pub fn server_ctx(&self, tool: &str, meta: &Value) -> Result<RequestCtx> {
        let adapter = &self.services.adapter;
        let found = adapter
            .server_cwd(&self.env, self.workspace.as_deref())
            .and_then(|cwd| Project::resolve(&cwd, &self.services.home));
        let project = match found {
            Ok(project) => {
                lock(&self.last).project = Some(project.clone());
                project
            }
            // Stored text stays readable after the worktree was deleted. Runs need the directory (EX-9).
            Err(e) => {
                let last = lock(&self.last).project.clone();
                last.filter(|_| !crate::tools::needs_worktree(tool)).ok_or(e)?
            }
        };
        let session = meta_text(meta, SESSION_KEYS)
            .map(SessionId::new)
            .filter(SessionId::is_known);
        let session = if let Some(session) = session {
            lock(&self.last).session = Some(session.clone());
            session
        } else {
            let sent_before = lock(&self.last).session.clone();
            sent_before
                .or_else(|| adapter.server_session(&self.env).map(SessionId::new))
                .unwrap_or_default()
        };
        let mut ctx = RequestCtx::new(adapter.profile().id, project, session, now_ms());
        // A purge never acts on a session that we only worked out.
        if !ctx.session.is_known() && tool != "ctx_purge" {
            ctx.session = self.seen_session(&ctx).unwrap_or_default();
        }
        ctx.call_id = meta_text(meta, CALL_KEYS).map(ToOwned::to_owned);
        Ok(ctx)
    }

    /// The session that the hooks recorded, for hosts that do not send one. Not kept: the user may start another.
    fn seen_session(&self, ctx: &RequestCtx) -> Option<SessionId> {
        let store = self.services.stores.open(&ctx.project).ok()?;
        store
            .session_since(ctx, self.started_ms.saturating_sub(START_SLACK_MS))
            .ok()?
    }

    /// Context of a bridge message. Each message names its own directory and session.
    pub fn bridge_ctx(&self, message: &Value) -> Result<RequestCtx> {
        let cwd = bridge_cwd(message)?;
        let project = Project::resolve(&cwd, &self.services.home)?;
        let session = SessionId::new(text(message, "session").unwrap_or_default());
        let mut ctx = RequestCtx::new(self.services.adapter.profile().id, project, session, now_ms());
        ctx.call_id = text(message, "callId")
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Ok(ctx)
    }
}

pub fn bridge_cwd(message: &Value) -> Result<PathBuf> {
    text(message, "cwd")
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .map(Path::to_path_buf)
        .ok_or_else(|| Error::new(Code::NoProject, "the message has no absolute `cwd`"))
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

/// Where hosts put the session id: Codex in its turn metadata or as the thread id, others under a plain name.
const SESSION_KEYS: &[&[&str]] = &[
    &["x-codex-turn-metadata", "session_id"],
    &["threadId"],
    &["sessionId"],
];

/// Where hosts put the id of the tool call: Claude Code.
const CALL_KEYS: &[&[&str]] = &[&["claudecode/toolUseId"]];

fn meta_text<'a>(meta: &'a Value, places: &[&[&str]]) -> Option<&'a str> {
    places
        .iter()
        .find_map(|path| path.iter().try_fold(meta, |v, key| v.get(key))?.as_str())
        .filter(|s| !s.is_empty())
}

/// Remembers the stores that were used, so that they can be closed at the end.
struct Opened {
    inner: Arc<dyn Stores>,
    seen: Mutex<BTreeMap<String, Arc<dyn Store>>>,
}

impl Stores for Opened {
    fn open(&self, project: &Project) -> Result<Arc<dyn Store>> {
        let store = self.inner.open(project)?;
        lock(&self.seen).insert(project.key.clone(), Arc::clone(&store));
        Ok(store)
    }
}
