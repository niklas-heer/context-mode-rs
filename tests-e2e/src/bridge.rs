//! Client for `docs/bridge.md`: what a JavaScript shim does.

use std::path::Path;

use serde_json::{Value, json};

use crate::cli;
use crate::proc::PATIENCE;
use crate::reply::Reply;
use crate::wire::Wire;
use crate::world::World;

pub struct Bridge {
    pub wire: Wire,
    next: u64,
}

impl Bridge {
    /// A bridge after a successful `hello`, and the reply to it.
    #[track_caller]
    pub fn start(world: &World, agent: &str) -> (Self, Value) {
        let mut bridge = Self::spawn(world, agent);
        let hello = bridge.request(json!({"type": "hello", "host": agent, "hostVersion": "1.0.0"}));
        assert_eq!(hello["ok"], true, "{hello}");
        (bridge, hello)
    }

    #[track_caller]
    pub fn spawn(world: &World, agent: &str) -> Self {
        Self {
            wire: Wire::start(world.command(&cli::bridge(agent))),
            next: 0,
        }
    }

    /// Adds version and id, sends, and gives the id.
    pub fn send(&mut self, mut message: Value) -> u64 {
        self.next += 1;
        if message.get("v").is_none() {
            message["v"] = 1.into();
        }
        message["id"] = self.next.into();
        self.wire.send(&message);
        self.next
    }

    #[track_caller]
    pub fn request(&mut self, message: Value) -> Value {
        let id = self.send(message);
        self.wire.reply(id, PATIENCE)
    }

    /// Gives `effects`.
    #[track_caller]
    pub fn event(&mut self, name: &str, cwd: &Path, session: &str, payload: &Value) -> Value {
        let reply = self.request(json!({
            "type": "event", "name": name, "cwd": cwd, "session": session, "payload": payload,
        }));
        assert_eq!(reply["ok"], true, "event {name}: {reply}");
        reply["effects"].clone()
    }

    pub fn begin(&mut self, tool: &str, cwd: &Path, session: &str, args: &Value) -> u64 {
        let call_id = format!("call-{}", self.next);
        self.send(json!({
            "type": "call", "tool": tool, "cwd": cwd, "session": session, "callId": call_id, "args": args,
        }))
    }

    #[track_caller]
    pub fn call(&mut self, tool: &str, cwd: &Path, session: &str, args: &Value) -> Reply {
        let id = self.begin(tool, cwd, session, args);
        Reply::from_bridge(&self.wire.reply(id, PATIENCE))
    }

    pub fn cancel(&mut self, id: u64) {
        self.wire.send(&json!({"v": 1, "type": "cancel", "id": id}));
    }
}
