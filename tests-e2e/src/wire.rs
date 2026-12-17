//! A child process that speaks one JSON message per line. Base of the MCP and the bridge client.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::proc;

pub struct Wire {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// Messages that arrived while a caller waited for another one.
    waiting: Vec<Value>,
    /// Every line from stdout, as it arrived.
    pub log: Vec<String>,
}

impl Wire {
    #[track_caller]
    pub fn start(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("{command:?}: {e}"));
        let (send, lines) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || {
            for line in out.split(b'\n') {
                let Ok(line) = line else { break };
                if send.send(String::from_utf8_lossy(&line).into_owned()).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&stderr);
        let mut err = child.stderr.take().unwrap();
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = err.read(&mut buffer) {
                sink.lock().unwrap().extend_from_slice(&buffer[..n]);
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
            stderr,
            waiting: Vec::new(),
            log: Vec::new(),
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    /// Sends bytes as they are. A child that is gone shows up at the next receive.
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        if let Some(stdin) = &mut self.stdin {
            drop(stdin.write_all(bytes).and_then(|()| stdin.flush()));
        }
    }

    pub fn send(&mut self, message: &Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.send_bytes(line.as_bytes());
    }

    /// The first message that `wanted` accepts. Others stay for later callers. `None` after `limit` or when the
    /// child closed its output.
    #[track_caller]
    pub fn receive(&mut self, limit: Duration, wanted: impl Fn(&Value) -> bool) -> Option<Value> {
        if let Some(i) = self.waiting.iter().position(&wanted) {
            return Some(self.waiting.remove(i));
        }
        let end = Instant::now() + limit;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let message: Value = serde_json::from_str(&line)
                        .unwrap_or_else(|e| panic!("stdout has a line that is not a message ({e}): {line}"));
                    self.log.push(line);
                    if wanted(&message) {
                        return Some(message);
                    }
                    self.waiting.push(message);
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// [`Wire::receive`] for the reply to `id`, which must come.
    #[track_caller]
    pub fn reply(&mut self, id: u64, limit: Duration) -> Value {
        match self.receive(limit, |m| m["id"] == id) {
            Some(message) => message,
            None => panic!(
                "no reply to request {id} (exit status: {:?}, stderr: {})",
                self.child.try_wait(),
                self.stderr()
            ),
        }
    }

    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    pub fn wait_exit(&mut self, limit: Duration) -> Option<ExitStatus> {
        proc::wait(&mut self.child, limit)
    }

    /// SIGKILL, without a chance to clean up.
    pub fn kill(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.close_stdin();
        if proc::wait(&mut self.child, Duration::from_secs(3)).is_none() {
            self.kill();
        }
    }
}
