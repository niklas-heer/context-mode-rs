//! A bounded set of threads. They start on demand and end when there is nothing to do, so an idle server has none.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

type Work = Box<dyn FnOnce() + Send>;

struct Task {
    /// Tasks with the same key run one after the other, in order.
    key: Option<String>,
    work: Work,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Task>,
    busy: BTreeSet<String>,
    threads: usize,
}

impl State {
    /// The oldest task whose key is free.
    fn take(&mut self) -> Option<Task> {
        let free = |t: &Task| t.key.as_ref().is_none_or(|k| !self.busy.contains(k));
        let at = self.queue.iter().position(free)?;
        let task = self.queue.remove(at)?;
        self.busy.extend(task.key.clone());
        Some(task)
    }
}

#[derive(Clone)]
pub struct Pool {
    shared: Arc<(Mutex<State>, Condvar)>,
    limit: usize,
}

impl Pool {
    pub fn new(limit: usize) -> Self {
        Self {
            shared: Arc::default(),
            limit,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.shared.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn submit(&self, key: Option<String>, work: impl FnOnce() + Send + 'static) {
        {
            let mut state = self.state();
            state.queue.push_back(Task {
                key,
                work: Box::new(work),
            });
            if state.threads >= self.limit {
                return;
            }
            state.threads += 1;
        }
        let pool = self.clone();
        let started = std::thread::Builder::new()
            .name("ctx-call".to_owned())
            .spawn(move || pool.work());
        if started.is_err() {
            // The system has no thread to give. The caller does the work, so that nothing waits forever.
            self.work();
        }
    }

    /// A task that waits for its key needs no wake-up: the thread that holds the key looks here again.
    fn work(&self) {
        loop {
            let Some(task) = ({
                let mut state = self.state();
                let task = state.take();
                if task.is_none() {
                    state.threads -= 1;
                    self.shared.1.notify_all();
                }
                task
            }) else {
                return;
            };
            (task.work)();
            if let Some(key) = &task.key {
                self.state().busy.remove(key);
            }
        }
    }

    /// Wait until all tasks are done. False when `limit` passed first.
    pub fn wait_idle(&self, limit: Duration) -> bool {
        let wait = self
            .shared
            .1
            .wait_timeout_while(self.state(), limit, |s| s.threads > 0);
        !wait.unwrap_or_else(PoisonError::into_inner).1.timed_out()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn tasks_are_bounded_and_keyed_tasks_keep_their_order() {
        let pool = Pool::new(4);
        let (running, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (tx, rx) = mpsc::channel();
        for i in 0..60 {
            let (running, most, tx) = (running.clone(), most.clone(), tx.clone());
            pool.submit(Some(format!("k{}", i % 3)), move || {
                most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_micros(200));
                running.fetch_sub(1, Ordering::SeqCst);
                tx.send(i).unwrap();
            });
        }
        assert!(pool.wait_idle(Duration::from_secs(10)));
        drop(tx);
        let done: Vec<i32> = rx.iter().collect();
        assert_eq!(done.len(), 60);
        assert!(most.load(Ordering::SeqCst) <= 3, "one per key");
        for key in 0..3 {
            let order: Vec<_> = done.iter().filter(|i| *i % 3 == key).collect();
            assert!(order.is_sorted(), "{order:?}");
        }
    }
}
