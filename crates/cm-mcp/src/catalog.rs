//! What the model reads about us: instructions, descriptions and schemas. The limits are in MC-4.

use std::sync::LazyLock;

use cm_core::config::SandboxConfig;
use cm_core::consts::{EXEC_TIMEOUT_MS, TOOLS};
use cm_core::exec::Language;
use serde_json::{Map, Value, json};

/// The same bytes for every client and protocol version.
pub const INSTRUCTIONS: &str = include_str!("instructions.txt").trim_ascii_end();

/// Most commands in one `ctx_batch`, so that its footer always fits.
pub const MAX_COMMANDS: usize = 32;
/// Most queries in one call, so that each one gets a useful share of the reply.
pub const MAX_QUERIES: usize = 10;

static LIST: LazyLock<Value> = LazyLock::new(|| Value::Array(TOOLS.iter().map(|name| tool(name)).collect()));

pub fn tools() -> &'static Value {
    &LIST
}

/// The list with hints that fit what the user's config lets a run do (MC-5c).
pub fn tools_for(sandbox: &SandboxConfig) -> Value {
    let mut tools = tools().clone();
    for tool in tools.as_array_mut().into_iter().flatten() {
        let name = tool.get("name").and_then(Value::as_str);
        if !matches!(name, Some("ctx_execute" | "ctx_batch")) {
            continue;
        }
        if let Some(hints) = tool.get_mut("annotations").and_then(Value::as_object_mut) {
            let free = sandbox.allow_unconfined;
            hints.insert("destructiveHint".to_owned(), (free || sandbox.allow_write).into());
            hints.insert("openWorldHint".to_owned(), (free || sandbox.allow_network).into());
        }
    }
    tools
}

/// Argument names of one tool, in schema order.
pub fn fields(tool: &str) -> Vec<&'static str> {
    let find = |t: &&Value| t.get("name").and_then(Value::as_str) == Some(tool);
    LIST.as_array()
        .into_iter()
        .flatten()
        .find(find)
        .and_then(|t| t.pointer("/inputSchema/properties")?.as_object())
        .into_iter()
        .flat_map(Map::keys)
        .map(String::as_str)
        .collect()
}

fn tool(name: &str) -> Value {
    let (description, properties, required, hints) = match name {
        "ctx_execute" => execute(),
        "ctx_batch" => batch(),
        "ctx_index" => index(),
        "ctx_search" => search(),
        "ctx_resume" => resume(),
        "ctx_stats" => stats(),
        "ctx_doctor" => doctor(),
        "ctx_upgrade" => upgrade(),
        _ => purge(),
    };
    let mut tool = json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": hints,
    });
    if name == "ctx_execute"
        && let Some(map) = tool.as_object_mut()
    {
        map.insert("_meta".to_owned(), json!({ "anthropic/alwaysLoad": true }));
    }
    tool
}

type Parts = (&'static str, Value, Value, Value);

fn execute() -> Parts {
    let languages = Language::ALL.map(Language::as_str);
    (
        "Run code in a sandbox and get its output. Use it for commands with long output, and to compute an answer \
         from a file (`file`, path in $CTX_FILE) or a stored text (`source`, on stdin and as $CTX_SOURCE), so that \
         only the answer reaches you.\n\
         The first line of the reply is `exit <code> · <bytes> B · sandbox <tier>`, then the output. Output over \
         16 KB, or over 4 KB with `intent`, is stored whole, and you get the passages that fit `intent` best plus \
         the calls for the rest.\n\
         The worktree is the working directory. Changes to it are dropped and the network is off, unless you ask for \
         `write` or `network` and the user's config allows it.\n\
         `morrow` code is a pure program with `pub fn main() -> String`. `import host` gives it `host.read_file(path)`, \
         `host.file()`, `host.source()` and `host.print(text)`.",
        json!({
            "language": { "type": "string", "enum": languages },
            "code": { "type": "string" },
            "file": { "type": "string", "description": "File in the project; its path is in $CTX_FILE" },
            "source": { "type": "string", "description": "Stored text to process: handle (s12) or label" },
            "intent": { "type": "string", "description": "What you look for in the output" },
            "timeoutMs": { "type": "integer", "minimum": 1, "maximum": EXEC_TIMEOUT_MS },
            "background": { "type": "boolean", "description": "Return a job handle at once. Its output is stored when the job ends" },
            "summary": { "type": "string", "description": "A few words for the label of the stored output" },
            "network": { "type": "boolean", "description": "Ask for network access" },
            "write": { "type": "boolean", "description": "Ask to keep changes to the worktree" },
        }),
        json!(["language", "code"]),
        // Codex refuses or asks for a tool that says nothing about the outside world. `tools_for` corrects this one.
        json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }),
    )
}

fn batch() -> Parts {
    (
        "Run several shell commands in the sandbox, up to 4 at a time, store every output, and answer your queries \
         over them. Use it instead of a series of commands when you know what you want to find out.\n\
         The reply has the best passages for each query, then one line per command with its exit code, size and \
         handle. A failing command does not stop the others. The commands do not see each other's changes, and the \
         whole call has 10 minutes.",
        json!({
            "commands": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": MAX_COMMANDS },
            "queries": { "type": "array", "items": { "type": "string" }, "maxItems": MAX_QUERIES, "description": "Questions or keywords" },
            "network": { "type": "boolean", "description": "Ask for network access" },
            "write": { "type": "boolean", "description": "Ask to keep changes to the worktree" },
        }),
        json!(["commands", "queries"]),
        json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }),
    )
}

fn index() -> Parts {
    (
        "Store text so that ctx_search can find passages in it. Give exactly one of `path`, `content` and `url`. A \
         folder is walked with its .gitignore files; binary files are skipped. A web page is fetched and turned into \
         Markdown.\n\
         The reply names the handle, the size and the search call. Indexing the same label again replaces what the \
         label finds; the old handle still reads the old text.",
        json!({
            "path": { "type": "string", "description": "File or folder in the project" },
            "content": { "type": "string", "description": "Text to store" },
            "url": { "type": "string", "description": "http or https address" },
            "source": { "type": "string", "description": "Label; the default is the path, the URL or the first line" },
        }),
        json!([]),
        json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true }),
    )
}

fn search() -> Parts {
    (
        "Search stored output, indexed files and pages, and earlier prompts and decisions. Send keywords, \
         identifiers or paths; several queries in one call are cheaper than several calls.\n\
         Each hit shows its handle, label, position and a passage. A `More:` line is the exact call for the next \
         hits.\n\
         To read one source in order, send `queries: [\"\"]` with `source`; `offset` is then a byte position. To see \
         what happened when, send `sort: \"timeline\"`; `queries` may then be empty.",
        json!({
            "queries": { "type": "array", "items": { "type": "string" }, "maxItems": MAX_QUERIES },
            "scope": { "type": "string", "enum": ["session", "worktree", "project"], "description": "Default: worktree" },
            "source": { "type": "string", "description": "Handle (s12), label, `decision` or `prompt`" },
            "offset": { "type": "integer", "minimum": 0, "description": "Hits to skip, or the byte position of an ordered read" },
            "sort": { "type": "string", "enum": ["relevance", "timeline"] },
            "after": { "type": "string", "description": "Timeline only: epoch milliseconds or the cursor of a `More:` line" },
        }),
        json!(["queries"]),
        json!({ "readOnlyHint": true }),
    )
}

fn resume() -> Parts {
    (
        "See what happened in this session before a compaction: the last request, open errors, changed files, \
         decisions and indexed sources, in at most 2 KB. Long entries appear as `#<seq>`; send that number as `seq` \
         to read the entry in full.",
        json!({
            "session": { "type": "string", "description": "Session id; default is the current one" },
            "seq": { "type": "integer", "minimum": 1, "description": "Journal row to read in full" },
            "offset": { "type": "integer", "minimum": 0, "description": "Byte position in that row" },
        }),
        json!([]),
        json!({ "readOnlyHint": true }),
    )
}

fn stats() -> Parts {
    (
        "Show how many bytes stayed out of the context, for this session, this project and all projects, per tool \
         and per agent.",
        json!({}),
        json!([]),
        json!({ "readOnlyHint": true }),
    )
}

fn doctor() -> Parts {
    (
        "Check this installation: sandbox, hooks, agent config, store, policy and runtimes. One row per check with \
         PASS, WARN or FAIL. A FAIL names its cause and one fix.",
        json!({}),
        json!([]),
        json!({ "readOnlyHint": true }),
    )
}

fn upgrade() -> Parts {
    (
        "Repair or remove our entries in the agent's config. `upgrade` writes them again, keeps the user's values \
         and says how to update the binary; it downloads nothing. `uninstall` removes them and stops this server. \
         Use it only when the user asks.",
        json!({
            "mode": { "type": "string", "enum": ["upgrade", "uninstall"], "description": "Default: upgrade" },
            "confirmDelete": { "type": "boolean", "description": "With uninstall: also delete all stored data" },
        }),
        json!([]),
        json!({ "readOnlyHint": false, "destructiveHint": true }),
    )
}

fn purge() -> Parts {
    (
        "Delete stored text and journal rows for good. Give exactly one of `session`, `source` and `project`. The \
         reply says how many rows were deleted. Use it only when the user asks.",
        json!({
            "session": { "type": "string", "description": "Session id; empty for the current one" },
            "source": { "type": "string", "description": "Handle (s12) or label" },
            "project": { "type": "boolean", "description": "true empties the store of this project" },
        }),
        json!([]),
        json!({ "readOnlyHint": false, "destructiveHint": true }),
    )
}
