//! What the MCP server and the bridge share: one reader, a bounded pool for calls, whole frames out, and an
//! orderly end. The main thread only waits for the reason to stop, so an idle server does nothing (LC-2).

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cm_core::consts::{HOOK_INPUT_MAX, INDEX_BATCH};
use cm_core::project::Project;
use cm_core::store::Store;
use cm_core::{CancelToken, Error, RequestCtx, Result};
use serde_json::Value;

use crate::host::Host;
use crate::pool::Pool;
use crate::tools::{self, Call, jobs::Jobs};
use crate::wire::{Frames, Line, read_line};
use crate::{ToolReply, parent};

/// Requests that run at the same time (`docs/bridge.md`).
const CONCURRENCY: usize = 32;
/// After the input ended, calls that are almost done may still answer. A client that writes its requests and closes
/// the pipe at once gets its replies this way.
const GRACE: Duration = Duration::from_millis(500);
/// Time for cancelled runs to kill their children (MC-7). Together with [`GRACE`] below the 2 s of LC-1.
const STOP_WAIT: Duration = Duration::from_millis(1_000);

/// Why the server ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    InputClosed,
    OutputClosed,
    ParentDied,
    /// Asked for, by `bye` or by an uninstall. The reply is already flushed.
    Stop,
}

pub trait Protocol: Send + 'static {
    fn handle(&self, core: &Arc<Core>, line: Line);
}

pub struct Core {
    pub host: Host,
    pub frames: Frames,
    pub pool: Pool,
    jobs: Jobs,
    root: CancelToken,
    running: Mutex<BTreeMap<String, CancelToken>>,
    indexing: AtomicBool,
    end: Sender<End>,
}

pub fn drive(
    host: Host,
    mut input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    protocol: impl Protocol,
) -> Result<()> {
    let (end, ended) = channel();
    let root = CancelToken::new();
    let core = Arc::new(Core {
        host,
        frames: Frames::new(output, end.clone()),
        pool: Pool::new(CONCURRENCY),
        jobs: Jobs::new(root.clone()),
        root,
        running: Mutex::default(),
        indexing: AtomicBool::new(false),
        end: end.clone(),
    });
    parent::watch(end.clone());
    let reader = Arc::clone(&core);
    std::thread::Builder::new()
        .name("ctx-read".to_owned())
        .spawn(move || {
            while let Some(line) = read_line(&mut input, HOOK_INPUT_MAX) {
                protocol.handle(&reader, line);
            }
            let _ = end.send(End::InputClosed);
        })?;
    let reason = ended.recv().map_err(Error::internal)?;
    core.shut_down(reason);
    Ok(())
}

/// One tool call from either protocol.
pub struct CallRequest<C, S> {
    /// The request id as JSON text.
    pub id: String,
    pub tool: String,
    pub args: Value,
    /// Builds the context on the worker, because it reads the file system.
    pub context: C,
    /// Sends the reply. The flag says that the caller or the shutdown cancelled the call.
    pub send: S,
}

impl Core {
    fn running(&self) -> MutexGuard<'_, BTreeMap<String, CancelToken>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stop(&self) {
        let _ = self.end.send(End::Stop);
    }

    /// Cancel a waiting or running call. An unknown id is ignored, because the call may just have ended.
    pub fn cancel(&self, id: &str) {
        if let Some(token) = self.running().get(id) {
            token.cancel();
        }
    }

    /// False when a call with this id is still open. It then does not start.
    pub fn call<C, S>(self: &Arc<Self>, request: CallRequest<C, S>) -> bool
    where
        C: FnOnce(&Host, &str) -> Result<RequestCtx> + Send + 'static,
        S: FnOnce(&Core, ToolReply, bool) + Send + 'static,
    {
        let token = self.root.child();
        {
            let mut running = self.running();
            if running.contains_key(&request.id) {
                return false;
            }
            running.insert(request.id.clone(), token.clone());
        }
        let core = Arc::clone(self);
        self.pool.submit(None, move || {
            let CallRequest {
                id,
                tool,
                args,
                context,
                send,
            } = request;
            let ctx = context(&core.host, &tool).map(|ctx| RequestCtx {
                cancel: token.clone(),
                ..ctx
            });
            let reply = match &ctx {
                Ok(ctx) => tools::run(
                    &Call {
                        services: &core.host.services,
                        ctx,
                        jobs: Some(&core.jobs),
                        env: Some(&core.host.env),
                    },
                    &tool,
                    &args,
                ),
                Err(e) => tools::without_project(&tool, e),
            };
            core.running().remove(&id);
            let stop = reply.stop_server;
            send(&core, reply, token.is_cancelled());
            if stop {
                core.stop();
            } else if let Ok(ctx) = ctx
                && tools::stores_text(&tool)
            {
                core.index_soon(ctx.project);
            }
        });
        true
    }

    /// Index what was stored without an index, now that the reply is out. At most one such task runs. What it
    /// misses is indexed by the next search.
    pub fn index_soon(self: &Arc<Self>, project: Project) {
        if self.root.is_cancelled() || self.indexing.swap(true, Ordering::SeqCst) {
            return;
        }
        let core = Arc::clone(self);
        self.pool.submit(None, move || {
            if let Ok(store) = core.host.services.stores.open(&project) {
                index_waiting(store.as_ref(), &core.root);
            }
            core.indexing.store(false, Ordering::SeqCst);
        });
    }

    fn shut_down(&self, reason: End) {
        if reason == End::InputClosed {
            self.pool.wait_idle(GRACE);
        }
        self.root.cancel();
        let until = Instant::now() + STOP_WAIT;
        let calls = self.pool.wait_idle(STOP_WAIT);
        let jobs = self.jobs.wait(until.saturating_duration_since(Instant::now()));
        if calls && jobs {
            self.host.close_stores();
        }
    }
}

/// Index in steps of one transaction each, until nothing waits or `cancel` is set.
pub fn index_waiting(store: &dyn Store, cancel: &CancelToken) {
    let mut before = u64::MAX;
    while !cancel.is_cancelled() {
        match store.index_pending(INDEX_BATCH as u64) {
            Ok(left) if left > 0 && left < before => before = left,
            _ => return,
        }
    }
}
