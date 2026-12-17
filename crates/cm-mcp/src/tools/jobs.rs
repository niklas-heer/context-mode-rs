//! Background runs (EX-8). They belong to the server and end with it.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cm_core::consts::BACKGROUND_MAX;
use cm_core::{CancelToken, Error, Result};

#[derive(Clone)]
pub struct Jobs {
    root: CancelToken,
    next: Arc<AtomicU64>,
    running: Arc<(Mutex<BTreeSet<String>>, Condvar)>,
}

impl Jobs {
    pub fn new(root: CancelToken) -> Self {
        Self {
            root,
            next: Arc::new(AtomicU64::new(1)),
            running: Arc::default(),
        }
    }

    fn running(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.running.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_running(&self, handle: &str) -> bool {
        self.running().contains(handle)
    }

    /// A handle that no earlier server of this project used: the start time and a counter.
    pub fn handle(&self, now_ms: i64) -> String {
        format!("job-{now_ms:x}-{}", self.next.fetch_add(1, Ordering::Relaxed))
    }

    /// Run `work` on its own thread. The token is cancelled when the server ends.
    pub fn start(&self, handle: &str, work: impl FnOnce(CancelToken) + Send + 'static) -> Result<()> {
        {
            let mut running = self.running();
            if running.len() >= BACKGROUND_MAX {
                return Err(Error::invalid(format!(
                    "{BACKGROUND_MAX} background jobs are running, which is the most. Run this without `background`, \
                     or wait until a job has ended"
                )));
            }
            running.insert(handle.to_owned());
        }
        let jobs = self.clone();
        let name = handle.to_owned();
        let started = std::thread::Builder::new()
            .name("ctx-job".to_owned())
            .spawn(move || {
                work(jobs.root.child());
                jobs.end(&name);
            });
        started.map(|_| ()).map_err(|e| {
            self.end(handle);
            e.into()
        })
    }

    fn end(&self, handle: &str) {
        self.running().remove(handle);
        self.running.1.notify_all();
    }

    /// Wait until all jobs have ended. False when `limit` passed first.
    pub fn wait(&self, limit: Duration) -> bool {
        let wait = self
            .running
            .1
            .wait_timeout_while(self.running(), limit, |r| !r.is_empty());
        !wait.unwrap_or_else(PoisonError::into_inner).1.timed_out()
    }
}
