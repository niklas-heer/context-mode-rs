//! MCP client over stdio for both protocol generations.

use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::Duration;

use serde_json::{Value, json};

use crate::cli;
use crate::proc::PATIENCE;
use crate::reply::Reply;
use crate::wire::Wire;
use crate::world::World;

/// The nine tools in the order of MC-3.
pub const TOOLS: [&str; 9] = [
    "ctx_execute",
    "ctx_batch",
    "ctx_index",
    "ctx_search",
    "ctx_resume",
    "ctx_stats",
    "ctx_doctor",
    "ctx_upgrade",
    "ctx_purge",
];

/// Versions that start with `initialize`.
pub const LEGACY: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
/// The stateless version. Each request carries it in `_meta`.
pub const STATELESS: &str = "2026-07-28";

pub struct Mcp {
    pub wire: Wire,
    next: u64,
    stateless: bool,
}

impl Mcp {
    /// A server in the project, after the handshake.
    #[track_caller]
    pub fn start(world: &World, agent: &str) -> Self {
        Self::start_in(world, agent, &world.project)
    }

    #[track_caller]
    pub fn start_in(world: &World, agent: &str, dir: &Path) -> Self {
        let mut command = world.command(&cli::mcp(agent));
        command.current_dir(dir);
        let mut server = Self::spawn(command);
        server.initialize(LEGACY[3]);
        server
    }

    /// Any command that serves MCP, before the handshake.
    #[track_caller]
    pub fn spawn(command: Command) -> Self {
        Self {
            wire: Wire::start(command),
            next: 0,
            stateless: false,
        }
    }

    /// The handshake of the older versions. Gives the result of `initialize`.
    #[track_caller]
    pub fn initialize(&mut self, version: &str) -> Value {
        self.initialize_as(version, "e2e")
    }

    #[track_caller]
    pub fn initialize_as(&mut self, version: &str, client: &str) -> Value {
        let result = self.request(
            "initialize",
            json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": client, "version": "1"}}),
        );
        self.notify("notifications/initialized", json!({}));
        result
    }

    /// Switches this client to the stateless version. Gives the result of `server/discover`.
    #[track_caller]
    pub fn discover(&mut self) -> Value {
        self.stateless = true;
        self.request("server/discover", json!({}))
    }

    /// Sends a request and gives its id.
    pub fn send(&mut self, method: &str, mut params: Value) -> u64 {
        self.next += 1;
        if self.stateless {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": STATELESS,
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {"name": "e2e", "version": "1"},
            });
        }
        self.wire
            .send(&json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}));
        self.next
    }

    #[track_caller]
    pub fn wait(&mut self, id: u64) -> Value {
        self.wire.reply(id, PATIENCE)
    }

    #[track_caller]
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let message = self.wait(id);
        assert_eq!(message["jsonrpc"], "2.0", "{message}");
        assert!(message.get("error").is_none(), "{method} failed: {message}");
        message["result"].clone()
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.wire
            .send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Starts a tool call and gives its id.
    pub fn begin(&mut self, tool: &str, args: Value) -> u64 {
        self.send("tools/call", json!({"name": tool, "arguments": args}))
    }

    /// The reply to [`Mcp::begin`]. `None` when nothing comes within `limit`.
    #[track_caller]
    pub fn end(&mut self, id: u64, limit: Duration) -> Option<Reply> {
        let message = self.wire.receive(limit, |m| m["id"] == id)?;
        Some(Reply::from_mcp(&message["result"]))
    }

    #[track_caller]
    pub fn call(&mut self, tool: &str, args: Value) -> Reply {
        let id = self.begin(tool, args);
        let message = self.wait(id);
        assert!(
            message.get("error").is_none(),
            "{tool} gave a protocol error: {message}"
        );
        Reply::from_mcp(&message["result"])
    }

    pub fn cancel(&mut self, id: u64) {
        self.notify(
            "notifications/cancelled",
            json!({"requestId": id, "reason": "test"}),
        );
    }

    /// Closes the input and waits for the end.
    pub fn finish(mut self) -> Option<ExitStatus> {
        self.wire.close_stdin();
        self.wire.wait_exit(Duration::from_secs(5))
    }

    // Short forms for the calls that most tests need.

    #[track_caller]
    pub fn shell(&mut self, code: &str) -> Reply {
        self.call("ctx_execute", json!({"language": "shell", "code": code}))
    }

    #[track_caller]
    pub fn index(&mut self, label: &str, content: &str) -> Reply {
        self.call("ctx_index", json!({"content": content, "source": label}))
            .ok()
    }

    #[track_caller]
    pub fn search(&mut self, query: &str) -> Reply {
        self.call("ctx_search", json!({"queries": [query]})).ok()
    }

    /// The stored text of `source`, page by page (SE-10). `expected` is its length in bytes.
    #[track_caller]
    pub fn read(&mut self, source: &str, expected: usize) -> String {
        let mut text = String::new();
        while text.len() < expected {
            let args = json!({"queries": [""], "source": source, "offset": text.len()});
            let page = self.call("ctx_search", args).ok();
            assert!(
                page.blocks.len() >= 2,
                "header and page are separate blocks: {:?}",
                page.blocks
            );
            assert!(
                page.blocks[1].len() <= 16_384,
                "a page has {} B",
                page.blocks[1].len()
            );
            assert!(
                !page.blocks[1].is_empty(),
                "empty page at {} of {expected}",
                text.len()
            );
            text.push_str(&page.blocks[1]);
        }
        text
    }

    /// Value for an argument whose type the specification leaves open: `true` or the given text.
    #[track_caller]
    pub fn flag_or_text(&mut self, tool: &str, field: &str, text: &str) -> Value {
        let list = self.request("tools/list", json!({}));
        let tools = list["tools"].as_array().unwrap();
        let schema = &tools.iter().find(|t| t["name"] == tool).unwrap()["inputSchema"];
        if schema["properties"][field]["type"] == "boolean" {
            Value::Bool(true)
        } else {
            text.into()
        }
    }
}
