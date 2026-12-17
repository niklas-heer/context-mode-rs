//! A minimal MCP client over stdio: one JSON message per line, one request at a time.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub type Env = Vec<(String, String)>;

const REPLY_TIMEOUT: Duration = Duration::from_secs(120);

pub struct Reply {
    pub text: String,
    pub is_error: bool,
}

pub struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    last_id: u64,
}

impl Server {
    /// Starts the process with exactly the given environment. Does not talk to it yet.
    pub fn start(argv: &[String], cwd: &Path, env: &Env) -> Result<Self, String> {
        let (program, rest) = argv.split_first().ok_or("empty server command")?;
        let mut child = Command::new(program)
            .args(rest)
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {program}: {e}"))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("server has no stdout")?;
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            last_id: 0,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `initialize`, `notifications/initialized`, `tools/list`. Returns the tool names.
    pub fn handshake(&mut self) -> Result<Vec<String>, String> {
        self.request(
            "initialize",
            &json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "context-mode-rs-bench", "version": "1"}
            }),
        )?;
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        let list = self.request("tools/list", &json!({}))?;
        let names: Vec<String> = list
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.get("name")?.as_str().map(str::to_owned))
            .collect();
        if names.is_empty() {
            return Err("tools/list returned no tools".into());
        }
        Ok(names)
    }

    /// Calls a tool and joins the text blocks of the reply.
    pub fn tool(&mut self, name: &str, arguments: &Value) -> Result<Reply, String> {
        let result = self.request("tools/call", &json!({"name": name, "arguments": arguments}))?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("text")?.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let is_error = result.get("isError").and_then(Value::as_bool) == Some(true);
        Ok(Reply { text, is_error })
    }

    /// Like [`Self::tool`], but an error reply is an `Err`.
    pub fn tool_ok(&mut self, name: &str, arguments: &Value) -> Result<String, String> {
        let reply = self.tool(name, arguments)?;
        if reply.is_error {
            return Err(format!("{name} failed: {}", reply.text));
        }
        Ok(reply.text)
    }

    fn request(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = Instant::now() + REPLY_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).map_err(|e| match e {
                RecvTimeoutError::Timeout => format!("no reply to {method} in time"),
                RecvTimeoutError::Disconnected => format!("server ended before it answered {method}"),
            })?;
            let mut message: Value = serde_json::from_str(&line)
                .map_err(|e| format!("server wrote a line that is not JSON ({e})"))?;
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(format!("{method} failed: {error}"));
            }
            return Ok(message.get_mut("result").map(Value::take).unwrap_or_default());
        }
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("server input is closed")?;
        let mut line = message.to_string();
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("cannot write to the server: {e}"))
    }

    /// Closes stdin and waits for the process, so that it can checkpoint its store.
    pub fn close(mut self) {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Fails when the process has ended, which is the normal case.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
