# JavaScript shims

Pi, OMP and OpenCode load a JavaScript file instead of starting an MCP server. `context-mode-rs setup` writes that file. It joins
`bridge.js`, which speaks the protocol in [docs/bridge.md](../../../docs/bridge.md), with one file for the host. The result is a
single file, because OpenCode loads every file of its plugin directory as a plugin.

| Host | Written to | Reads |
|---|---|---|
| Pi | `~/.pi/agent/extensions/context-mode-rs/index.js` | `bridge.js`, `pi.js` |
| OMP | `~/.omp/agent/extensions/context-mode-rs/index.js` | `bridge.js`, `omp.js` |
| OpenCode 1 and 2 | `~/.config/opencode/plugins/context-mode-rs.js` | `bridge.js`, `opencode.js` |

The shims decide nothing. They send the host's event and carry out the reply.

## Events

`name` is the host's name for the event. `payload` is the host's event object as JSON, so functions are missing. `cwd` and `session`
are in the message itself.

### Pi

| Event | Fields the adapter needs | What the shim does with the reply |
|---|---|---|
| `session_start` | `reason`: `startup`, `reload`, `new`, `resume`, `fork` | nothing |
| `before_agent_start` | `prompt`, `messageType` | `inject` becomes a hidden message |
| `tool_call` | `toolCallId`, `toolName`, `input` | `deny` and `ask` block, `rewrite` changes `input` |
| `tool_result` | `toolCallId`, `toolName`, `input`, `content`, `details`, `isError` | `replace` changes `content` and keeps `details`. `inject` adds a text part |
| `session_compact` | `reason`, `compactionEntry` | nothing |

The instructions from `hello` go into the section `context-mode-rs` of Pi's system prompt.

### OMP

The names are the same as for Pi. These parts differ:

- `session_start` has no `reason`.
- `tool_call` and `tool_result` return `inject` as `additionalContext`.
- The instructions are one more block at the end of `systemPrompt`.

### OpenCode 1.x

A hook gets two objects. Both are in the payload: `{"input": …, "output": …}`.

| Event | Fields the adapter needs | What the shim does with the reply |
|---|---|---|
| `session.created`, `session.compacted` | the bus event itself, not a pair: `type`, `properties` | nothing |
| `chat.message` | `input.sessionID`, `output.parts[].text` | `inject` becomes a synthetic text part |
| `tool.execute.before` | `input.tool`, `input.callID`, `output.args` | `deny` and `ask` throw, `rewrite` changes `output.args` |
| `tool.execute.after` | `input.tool`, `input.callID`, `input.args`, `output.output`, `output.metadata` | `replace` changes `output.output` and keeps the rest |
| `experimental.session.compacting` | `input.sessionID` | `inject` is added to `output.context` |

### OpenCode 2.x

A hook gets one object, and the payload is that object.

| Event | Fields the adapter needs | What the shim does with the reply |
|---|---|---|
| `prompt` | `sessionID`, `messageID`, `prompt.text` | `inject` is a system part for this turn |
| `execute.before` | `tool`, `id`, `input` | `deny` and `ask` throw, `rewrite` changes `input` |
| `execute.after` | `tool`, `id`, `input`, `status`, `result.content`, `error` | `replace` changes `result.content` when `status` is `completed` |
| `compaction` | `sessionID` | `inject` is a system part for the summary |

In both versions the instructions from `hello` are one system message that never changes.

## Process

- Pi and OMP start the bridge at `session_start`. OpenCode starts it when it loads the plugin, because it asks for the tools then.
- All sessions of one host process share one bridge. It ends with the last session, and on a reload.
- If the bridge dies, open calls fail with one line, events continue without us, and the next prompt starts a new bridge.
- A `call` is sent once. An event waits at most 5 s.

`cargo test -p cm-setup --test shims` runs the files in Node.js against a small bridge.
