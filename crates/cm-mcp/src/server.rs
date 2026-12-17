//! MCP over JSON-RPC 2.0: the `initialize` generations and the stateless 2026-07-28 revision (MC-1, MC-2).

use std::sync::Arc;

use cm_core::consts::NAME;
use serde_json::{Map, Value, json};

use crate::ToolReply;
use crate::catalog::{self, INSTRUCTIONS};
use crate::core::{CallRequest, Core, Protocol};
use crate::wire::Line;

const STATELESS: &str = "2026-07-28";
/// Newest first. The first one answers an unknown version.
const HANDSHAKE: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// The list never changes while this binary is installed. One hour lets an upgrade show up.
const CACHE_MS: u64 = 3_600_000;

const PARSE_ERROR: i64 = -32_700;
const INVALID_REQUEST: i64 = -32_600;
const METHOD_NOT_FOUND: i64 = -32_601;
const INVALID_PARAMS: i64 = -32_602;
const UNSUPPORTED_VERSION: i64 = -32_022;

struct Failure {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl Failure {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

pub struct Mcp;

impl Protocol for Mcp {
    fn handle(&self, core: &Arc<Core>, line: Line) {
        let bytes = match line {
            Line::Message(bytes) => bytes,
            Line::TooLong => {
                let e = Failure::new(INVALID_REQUEST, "the message is longer than 64 MiB");
                return core.frames.send(&failed(&Value::Null, e));
            }
        };
        if bytes.trim_ascii().is_empty() {
            return;
        }
        match serde_json::from_slice(&bytes) {
            // 2025-03-26 clients may send several messages in one array.
            Ok(Value::Array(messages)) if !messages.is_empty() => {
                for message in messages {
                    one(core, message);
                }
            }
            Ok(message) => one(core, message),
            Err(e) => {
                let e = Failure::new(PARSE_ERROR, format!("the line is not JSON: {e}"));
                core.frames.send(&failed(&Value::Null, e));
            }
        }
    }
}

fn one(core: &Arc<Core>, mut message: Value) {
    let id = message.get("id").cloned();
    let valid_id = id.as_ref().is_none_or(|i| i.is_string() || i.is_number());
    let Some(method) = message.get("method").and_then(Value::as_str).map(str::to_owned) else {
        // We send no requests, so a response is a mistake of the client and needs no answer.
        if message.get("result").is_none() && message.get("error").is_none() {
            let e = Failure::new(INVALID_REQUEST, "not a JSON-RPC 2.0 request");
            let id = id.filter(|_| valid_id).unwrap_or_default();
            core.frames.send(&failed(&id, e));
        }
        return;
    };
    if !valid_id {
        let e = Failure::new(INVALID_REQUEST, "`id` must be a string or a number");
        return core.frames.send(&failed(&Value::Null, e));
    }
    let params = message.get_mut("params").map(Value::take).unwrap_or_default();
    let Some(id) = id else {
        if method == "notifications/cancelled"
            && let Some(id) = params.get("requestId")
        {
            core.cancel(&id.to_string());
        }
        return;
    };
    let stateless = match is_stateless(&method, &params) {
        Ok(stateless) => stateless,
        Err(e) => return core.frames.send(&failed(&id, e)),
    };
    let result = match method.as_str() {
        "initialize" if !stateless => Ok(initialize(&params)),
        "server/discover" => Ok(discover()),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": catalog::tools_for(&core.host.services.config.sandbox) })),
        "tools/call" => match call(core, &id, params, stateless) {
            Ok(()) => return,
            Err(e) => Err(e),
        },
        _ => Err(Failure::new(
            METHOD_NOT_FOUND,
            format!("no method `{}`", cm_core::text::prefix(&method, 80)),
        )),
    };
    let frame = match result {
        Ok(mut result) => {
            if stateless {
                if method != "ping" {
                    set(&mut result, "ttlMs", CACHE_MS.into());
                    set(&mut result, "cacheScope", "public".into());
                }
                complete(&mut result);
            }
            success(&id, &result)
        }
        Err(e) => failed(&id, e),
    };
    core.frames.send(&frame);
}

/// Whether the request uses per-request metadata. Such a request must be complete and name a version we serve.
fn is_stateless(method: &str, params: &Value) -> Result<bool, Failure> {
    let meta = |key: &str| params.get("_meta").and_then(|m| m.get(key));
    let (version, capabilities) = (meta(VERSION_KEY), meta(CLIENT_CAPABILITIES_KEY));
    if version.is_none() && capabilities.is_none() && method != "server/discover" {
        return Ok(false);
    }
    let Some(version) = version.and_then(Value::as_str) else {
        return Err(Failure::new(
            INVALID_PARAMS,
            format!("`_meta` needs `{VERSION_KEY}`"),
        ));
    };
    if version != STATELESS {
        return Err(Failure {
            data: Some(json!({ "supported": versions(), "requested": version })),
            ..Failure::new(UNSUPPORTED_VERSION, "Unsupported protocol version")
        });
    }
    if !capabilities.is_some_and(Value::is_object) {
        return Err(Failure::new(
            INVALID_PARAMS,
            format!("`_meta` needs `{CLIENT_CAPABILITIES_KEY}`"),
        ));
    }
    Ok(true)
}

fn versions() -> Vec<&'static str> {
    std::iter::once(STATELESS).chain(HANDSHAKE).collect()
}

fn server_info() -> Value {
    json!({ "name": NAME, "version": env!("CARGO_PKG_VERSION") })
}

fn initialize(params: &Value) -> Value {
    let wanted = params.get("protocolVersion").and_then(Value::as_str);
    let [newest, ..] = HANDSHAKE;
    let version = HANDSHAKE
        .into_iter()
        .find(|v| Some(*v) == wanted)
        .unwrap_or(newest);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": server_info(),
        "instructions": INSTRUCTIONS,
    })
}

fn discover() -> Value {
    json!({
        "supportedVersions": versions(),
        "capabilities": { "tools": {} },
        "instructions": INSTRUCTIONS,
    })
}

fn call(core: &Arc<Core>, id: &Value, mut params: Value, stateless: bool) -> Result<(), Failure> {
    let Some(tool) = params.get("name").and_then(Value::as_str).map(str::to_owned) else {
        return Err(Failure::new(INVALID_PARAMS, "`tools/call` needs `name`"));
    };
    let args = params.get_mut("arguments").map(Value::take).unwrap_or_default();
    let meta = params.get_mut("_meta").map(Value::take).unwrap_or_default();
    let reply_id = id.clone();
    let started = core.call(CallRequest {
        id: id.to_string(),
        tool,
        args,
        context: move |host: &crate::host::Host, tool: &str| host.server_ctx(tool, &meta),
        send: move |core: &Core, reply: ToolReply, cancelled: bool| {
            // MCP: a cancelled request gets no response.
            if !cancelled {
                let mut result = tool_result(&reply);
                if stateless {
                    complete(&mut result);
                }
                core.frames.send(&success(&reply_id, &result));
            }
        },
    });
    if started {
        Ok(())
    } else {
        Err(Failure::new(
            INVALID_REQUEST,
            "a request with this `id` is still running",
        ))
    }
}

fn tool_result(reply: &ToolReply) -> Value {
    let content: Vec<_> = reply
        .blocks
        .iter()
        .map(|text| json!({ "type": "text", "text": text }))
        .collect();
    json!({ "content": content, "isError": reply.is_error })
}

fn set(result: &mut Value, key: &str, value: Value) {
    if let Some(map) = result.as_object_mut() {
        map.insert(key.to_owned(), value);
    }
}

fn complete(result: &mut Value) {
    set(result, "resultType", "complete".into());
    let meta = Map::from_iter([(SERVER_INFO_KEY.to_owned(), server_info())]);
    set(result, "_meta", Value::Object(meta));
}

fn success(id: &Value, result: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failed(id: &Value, failure: Failure) -> Value {
    let mut error = json!({ "code": failure.code, "message": failure.message });
    if let Some(data) = failure.data {
        set(&mut error, "data", data);
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}
