//! The MCP server over stdio, the nine tools, and the bridge for agents that load a JavaScript shim.

mod args;
mod bridge;
mod catalog;
mod core;
mod host;
mod parent;
mod pool;
mod server;
mod text;
mod tools;
mod wire;

use std::io::{BufRead, Write};

use cm_core::adapter::Env;
use cm_core::event::{HookEffects, HookEvent};
use cm_core::services::Services;
use cm_core::{Error, RequestCtx, Result};
use serde_json::Value;

/// Result of a tool call. `blocks` become text content in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolReply {
    pub blocks: Vec<String>,
    pub is_error: bool,
    /// Answer first, then stop the server.
    pub stop_server: bool,
}

impl ToolReply {
    fn text(text: String) -> Self {
        Self {
            blocks: vec![text],
            ..Self::default()
        }
    }

    fn error(error: &Error) -> Self {
        Self {
            blocks: vec![error.to_string()],
            is_error: true,
            stop_server: false,
        }
    }

    /// Bytes that reach the model.
    fn len(&self) -> u64 {
        self.blocks.iter().map(|b| b.len() as u64).sum()
    }
}

/// Run one tool. Argument errors and failures become a reply with `is_error`.
///
/// Background jobs need a running server, so `background: true` is refused here. The timeline has no memory files,
/// because only a server knows the agent's environment.
pub fn call_tool(services: &Services, ctx: &RequestCtx, name: &str, args: &Value) -> ToolReply {
    tools::run(
        &tools::Call {
            services,
            ctx,
            jobs: None,
            env: None,
        },
        name,
        args,
    )
}

/// The `tools` array of `tools/list`. The same bytes on every call.
pub fn tool_list() -> Value {
    catalog::tools().clone()
}

/// Serve until the input ends. Returns after running calls were stopped.
pub fn serve(
    services: Services,
    env: &Env,
    workspace: Option<&std::path::Path>,
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
) -> Result<()> {
    let host = host::Host::new(services, env.clone(), workspace.map(Into::into));
    core::drive(host, input, output, server::Mcp)
}

/// The hook pipeline, passed in so that this crate does not depend on it.
pub type HookHandler = Box<dyn Fn(&Services, &Env, &HookEvent) -> Result<HookEffects> + Send + Sync>;

/// Serve the bridge protocol (`docs/bridge.md`) until the input ends.
///
/// The adapter's `decode` gets the whole bridge message (`name`, `cwd`, `session`, `payload`), not only its payload.
pub fn serve_bridge(
    services: Services,
    env: &Env,
    hook: HookHandler,
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
) -> Result<()> {
    let host = host::Host::new(services, env.clone(), None);
    core::drive(host, input, output, bridge::Bridge::new(hook))
}
