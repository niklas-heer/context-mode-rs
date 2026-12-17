//! The MCP server over stdio, the nine tools, and the bridge for agents that load a JavaScript shim.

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

/// Run one tool. Argument errors and failures become a reply with `is_error`.
pub fn call_tool(_services: &Services, _ctx: &RequestCtx, _name: &str, _args: &Value) -> ToolReply {
    ToolReply {
        blocks: vec![Error::internal("not built yet").to_string()],
        is_error: true,
        stop_server: false,
    }
}

/// The `tools` array of `tools/list`. The same bytes on every call.
pub fn tool_list() -> Value {
    Value::Array(Vec::new())
}

/// Serve until the input ends. Returns after running calls were stopped.
pub fn serve(
    _services: Services,
    _env: &Env,
    _workspace: Option<&std::path::Path>,
    _input: impl BufRead + Send + 'static,
    _output: impl Write + Send + 'static,
) -> Result<()> {
    Err(Error::internal("the server is not built yet"))
}

/// The hook pipeline, passed in so that this crate does not depend on it.
pub type HookHandler = Box<dyn Fn(&Services, &Env, &HookEvent) -> Result<HookEffects> + Send + Sync>;

/// Serve the bridge protocol (`docs/bridge.md`) until the input ends.
pub fn serve_bridge(
    _services: Services,
    _env: &Env,
    _hook: HookHandler,
    _input: impl BufRead + Send + 'static,
    _output: impl Write + Send + 'static,
) -> Result<()> {
    Err(Error::internal("the bridge is not built yet"))
}
