//! One agent session against the binary: native events in, effects out, and tool calls over the agent's channel.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::agent::{Compaction, Effect, Event, Host, Native, Outcome, Site, Source, Tool};
use crate::agents;
use crate::bridge::Bridge;
use crate::cli;
use crate::mcp::Mcp;
use crate::proc;
use crate::reply::Reply;
use crate::world::World;

pub struct Session<'w> {
    pub world: &'w World,
    pub host: &'static dyn Host,
    pub id: String,
    pub cwd: PathBuf,
    subagent: Option<(String, String)>,
    calls: u32,
    channel: Channel,
}

enum Channel {
    /// Hooks are processes of their own. The server starts with the first tool call.
    Hooks(Option<Mcp>),
    Bridge(Bridge),
}

impl<'w> Session<'w> {
    #[track_caller]
    pub fn new(world: &'w World, agent: &str, id: &str) -> Self {
        Self::of(world, agents::by_id(agent), id)
    }

    #[track_caller]
    pub fn of(world: &'w World, host: &'static dyn Host, id: &str) -> Self {
        let channel = if host.in_process() {
            Channel::Bridge(Bridge::start(world, host.id()).0)
        } else {
            Channel::Hooks(None)
        };
        Self {
            world,
            host,
            id: id.to_owned(),
            cwd: world.project.clone(),
            subagent: None,
            calls: 0,
            channel,
        }
    }

    #[must_use]
    pub fn at(mut self, cwd: &Path) -> Self {
        self.cwd = cwd.to_path_buf();
        self
    }

    /// Later events come from this subagent.
    pub fn enter_subagent(&mut self, id: &str, kind: &str) {
        self.subagent = Some((id.to_owned(), kind.to_owned()));
    }

    pub fn leave_subagent(&mut self) {
        self.subagent = None;
    }

    /// The event as this agent writes it. `None` when it has no such event.
    pub fn native(&mut self, event: &Event) -> Option<Native> {
        self.calls += 1;
        let call = format!("toolu_{:03}", self.calls);
        self.host.native(&self.site(&call), event)
    }

    /// Sends one event. Panics when the agent has no such event.
    #[track_caller]
    pub fn fire(&mut self, event: &Event) -> Effect {
        let native = self
            .native(event)
            .unwrap_or_else(|| panic!("{} has no event for {event:?}", self.host.id()));
        self.fire_native(event, &native)
    }

    #[track_caller]
    pub fn fire_native(&mut self, event: &Event, native: &Native) -> Effect {
        match &mut self.channel {
            Channel::Bridge(bridge) => {
                let effects = bridge.event(&native.name, &self.cwd, &self.id, &native.json);
                agents::bridge_effect(&effects)
            }
            Channel::Hooks(_) => {
                let mut command = self.world.command(&cli::hook(self.host.id()));
                command.current_dir(&self.cwd).envs(self.host.env(&self.site("")));
                let output = proc::run(command, native.json.to_string().as_bytes());
                self.host.effect(event, &output)
            }
        }
    }

    /// Calls one of our tools the way this agent does.
    #[track_caller]
    pub fn call(&mut self, tool: &str, args: &Value) -> Reply {
        match &mut self.channel {
            Channel::Bridge(bridge) => bridge.call(tool, &self.cwd, &self.id, args),
            Channel::Hooks(_) => self.server().call(tool, args.clone()),
        }
    }

    /// The MCP server of this session.
    #[track_caller]
    pub fn server(&mut self) -> &mut Mcp {
        if let Channel::Hooks(None) = self.channel {
            let mut command = self.world.command(&cli::mcp(self.host.id()));
            command.current_dir(&self.cwd).envs(self.host.env(&self.site("")));
            let mut server = Mcp::spawn(command);
            server.initialize(crate::mcp::LEGACY[3]);
            self.channel = Channel::Hooks(Some(server));
        }
        match &mut self.channel {
            Channel::Hooks(Some(server)) => server,
            _ => panic!("{} has no MCP server", self.host.id()),
        }
    }

    /// Compacts the conversation and gives the text that the agent adds to the context because of it. `prompt` is
    /// what the user writes next. Empty when the agent gives no signal.
    #[track_caller]
    pub fn compact(&mut self, prompt: &str) -> String {
        match self.host.compaction() {
            Compaction::SessionStart => {
                let text = self.fire(&Event::Start(Source::Compact)).injected().to_owned();
                let next = self.fire(&Event::prompt(prompt));
                format!("{text}\n{}", next.injected()).trim().to_owned()
            }
            Compaction::NextPrompt => {
                self.fire(&Event::Compact);
                self.fire(&Event::prompt(prompt)).injected().to_owned()
            }
            Compaction::Event => {
                let text = self.fire(&Event::Compact).injected().to_owned();
                let next = self.fire(&Event::prompt(prompt));
                format!("{text}\n{}", next.injected()).trim().to_owned()
            }
            Compaction::Never => self.fire(&Event::prompt(prompt)).injected().to_owned(),
        }
    }

    #[track_caller]
    pub fn say(&mut self, prompt: &str) -> Effect {
        self.fire(&Event::prompt(prompt))
    }

    #[track_caller]
    pub fn before(&mut self, tool: Tool) -> Effect {
        self.fire(&Event::Pre(tool))
    }

    #[track_caller]
    pub fn after(&mut self, tool: Tool, text: impl Into<String>) -> Effect {
        self.fire(&Event::post(tool, text))
    }

    #[track_caller]
    pub fn edited(&mut self, path: &Path) {
        self.fire(&Event::Post(
            Tool::Edit(path.to_path_buf()),
            Outcome::Text("The file was updated.".to_owned()),
        ));
    }

    #[track_caller]
    pub fn failed(&mut self, command: &str, code: i32, text: &str) {
        self.fire(&Event::failed(Tool::shell(command), code, text));
    }

    /// The state block on request (RE-1).
    #[track_caller]
    pub fn resume(&mut self) -> String {
        let id = self.id.clone();
        self.call("ctx_resume", &json!({"session": id})).ok().text()
    }

    fn site<'a>(&'a self, call: &'a str) -> Site<'a> {
        Site {
            session: &self.id,
            cwd: &self.cwd,
            call,
            subagent: self.subagent.as_ref().map(|(i, k)| (i.as_str(), k.as_str())),
        }
    }
}
