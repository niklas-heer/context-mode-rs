# Adapters

An adapter translates one agent's hook format into our own events, and our effects back into the agent's reply. This
file records the native format of each agent, how well we checked it, and the exact payloads that the JavaScript shims send. It
belongs to requirement AG-1 and section 10 of [behavior.md](behavior.md). The message framing of the shims is in
[bridge.md](bridge.md).

## How well each format was checked

"Docs" means the vendor's public documentation. "Source" means the vendor's public repository. "Types" means type definitions that the
vendor ships. "Run" means that the agent itself ran with our hooks and our server, while a fake model server on localhost played its model. No
format was checked with a real model.

| Agent | Checked against | Date | Assumed, not verified |
|---|---|---|---|
| Claude Code 2.1.351 | Run. Docs: hooks, permissions, settings, memory, subagents, MCP | 2026-12-17 | The text `<task-notification>` at the start of a prompt that the agent wrote |
| Codex 0.178.0 | Run. Docs: hooks, rules. Source: tag `rust-v0.178.0` | 2026-12-17 | Session id of an MCP server is not in its environment |
| Gemini CLI | Docs on `main`: hooks, policy engine, tools, configuration | 2026-12-17 | Exit code text in shell output |
| Qwen Code | Docs on `main`: hooks, settings | 2026-12-17 | Exit code text in shell output |
| Copilot CLI | Docs: hooks reference, configuration reference | 2026-12-17 | Tool names in custom agent files |
| VS Code | Docs: hooks reference (2026-12-15), settings reference | 2026-12-17 | The input field names of the built-in tools, and `additionalContext` on a prompt |
| Kiro | Docs: hook types, actions, tools, permissions | 2026-12-17 | Input field names of the built-in tools |
| ZCode | Docs and source at `82a618d` | 2026-12-17 | None known |
| Pi 1.10.0 | Run. Docs installed with the package | 2026-12-17 | None known |
| OMP | Types on `main` | 2026-12-17 | None known |
| OpenCode 1.19.6 | Docs and source at tag `v1.19.6` | 2026-12-17 | None known |
| OpenCode 2 | Types on the development branch | 2026-12-17 | The shape of `result`, and how a prompt takes extra text |

## Command hooks

Eight agents start our binary for each event. They write one JSON object to its stdin and read its stdout.

### Event names

| Our event | Claude Code, Codex, Qwen, ZCode | Gemini | Copilot CLI | VS Code | Kiro |
|---|---|---|---|---|---|
| Session start | `SessionStart` | `SessionStart` | `sessionStart` | `SessionStart` | `SessionStart`, `agentSpawn` |
| User prompt | `UserPromptSubmit` | `BeforeAgent` | `userPromptSubmitted` | `UserPromptSubmit` | `UserPromptSubmit`, `userPromptSubmit` |
| Before tool | `PreToolUse` | `BeforeTool` | `preToolUse` | `PreToolUse` | `PreToolUse`, `preToolUse` |
| After tool | `PostToolUse`, `PostToolUseFailure` | `AfterTool` | `postToolUse`, `postToolUseFailure` | `PostToolUse` | `PostToolUse`, `postToolUse` |
| Before compaction | `PreCompact` (not ZCode) | `PreCompress` | `preCompact` | `PreCompact` | `PreCompact` |

Every other event, also Codex `Stop`, decodes to nothing and gets an empty reply.

### Where a field is

All agents except Copilot CLI send `hook_event_name`, `session_id`, `cwd`, `tool_name` and `tool_input`. The call id is
`tool_use_id` where there is one. Gemini and Kiro send no call id. The result is `tool_response`, and a failed tool has `error` in its place.

Copilot CLI sends `sessionId`, `cwd`, `toolName`, `toolArgs` and `toolResult`. Its payload does not name the event, so the adapter
looks at the fields. `toolResult` means after tool. `toolName` with `error` means failed tool. `toolName` alone means before tool. `prompt`
means user prompt, `source` means session start, and `trigger` means before compaction. When the hook is configured with a name in
PascalCase, Copilot CLI sends the snake_case form with `hook_event_name`. The adapter reads both.

### One file for Copilot CLI and VS Code

Both read `~/.copilot/hooks/context-mode-rs.json`. The file must name its events in camelCase (`preToolUse`). Copilot CLI then
sends camelCase fields, and VS Code always sends snake_case fields. So a payload with `session_id` and `hook_event_name` comes from VS Code, and a
payload with `sessionId` comes from Copilot CLI. The hook command is `--agent copilot-cli` for both, and the event picks the adapter
(`Adapter::for_event`).

### Replies

Exit code 0 unless the table says otherwise. With nothing to say, stdout is empty.

| Agent | Deny | Ask | Rewrite | Replace | Add text |
|---|---|---|---|---|---|
| Claude Code | `permissionDecision: "deny"` | `"ask"` | not used | `updatedToolOutput` | `additionalContext` |
| Codex | `permissionDecision: "deny"` | becomes deny | `"allow"` with `updatedInput` | MCP results only, see below | `additionalContext` |
| Gemini | top level `decision: "deny"`, `reason` | becomes deny | not used | after tool: `decision: "deny"`, `reason` is the new text | `additionalContext` |
| Qwen | `permissionDecision: "deny"` | `"ask"` | not used | not used | `additionalContext` |
| Copilot CLI | top level `permissionDecision: "deny"` | becomes deny | not used | top level `modifiedResult` | top level `additionalContext` |
| VS Code | `permissionDecision: "deny"` | `"ask"` | not used | not used | `additionalContext` |
| Kiro | exit 2, reason on stderr | becomes deny | not used | not used | plain text on stdout, at session start and prompt only |
| ZCode | `permissionDecision: "deny"` | becomes deny | not used | not used | `additionalContext` |

Except where the table says "top level", the fields are inside `hookSpecificOutput`, next to `hookEventName`. The reason is
in `permissionDecisionReason`.

Notes:

- **Claude Code** checks the shape of `updatedToolOutput` against the tool. The adapter copies the original result and replaces only its text:
  `stdout` for Bash (and empties `stderr`), `file.content` for Read, `content` for Grep, the text blocks for MCP tools. A failed tool cannot be
  replaced. Above 30,000 characters of shell output, `stdout` has only the start, and `persistedOutputPath` names a file with all of it. The adapter
  passes the path on when it is in `<session>/tool-results` next to the transcript `<session>.jsonl`. The hook reads the file when its size is
  `persistedOutputSize` and it starts with `stdout`, apart from empty lines at the start, which the agent leaves out. A replacement drops `persistedOutputPath` and `persistedOutputSize`, because the agent would
  otherwise add its own preview. Nothing is printed for `PreCompact`, because the agent would take it as instructions for the summary.
- **Codex** has no field that replaces an MCP result. A reply `{"continue": false, "stopReason": …, "reason": <text>}` puts `reason` in
  place of the result and does not mark it as an error. `decision: "block"` would mark it as an error.
  The hook after a shell command gets only the shown text. The exit code and the whole output are in the transcript (`transcript_path`), in the
  `CommandExecution` item with the id of the call, so the adapter reads the end of that file. The transcript is no public format. Without such an item,
  the exit code is unknown and the shown text is stored.
  With `approval_policy = "never"`, Codex 0.178.0 refuses `ctx_index`, because the tool says that it may reach the internet. `ctx_execute` runs
  without approval while the network and write access are off in our config.
- **Copilot CLI** denies the call when a `preToolUse` hook ends with a non-zero code, so the exit code is always 0. It drops the output of
  `userPromptSubmitted` hooks. Text for a prompt therefore does not reach the model on this agent, see "Limits".
- **Kiro** shows stdout of the prompt hook to the model, so the adapter prints nothing there when it has nothing to say.

### Tool names

| Agent | Our tools | Other MCP tools |
|---|---|---|
| Claude Code, Qwen, ZCode, Codex | `mcp__<server>__ctx_…`, with any server name that contains `context-mode-rs` or `context_mode_rs`. This covers a plugin: `mcp__plugin_context-mode-rs_context-mode-rs__ctx_search` | `mcp__<server>__<tool>` |
| Gemini, VS Code | `mcp_context-mode-rs_ctx_…` | `mcp_<server>_<tool>`. The server ends at the first underscore |
| Copilot CLI | `context-mode-rs-ctx_…` | `<server>-<tool>`. Any name with a hyphen that is not a built-in tool |
| Kiro | `@context-mode-rs/ctx_…` or `mcp_context_mode_rs_ctx_…` | `@<server>/<tool>` or `mcp_<server>_<tool>` |
| Pi, OMP, OpenCode | `ctx_…` | `mcp__<server>__<tool>` |

## Payloads of the JavaScript shims

A shim sends `{"type":"event","name":…,"cwd":…,"session":…,"payload":…}`. The bridge passes the object
`{"name", "cwd", "session", "payload"}` to `Adapter::decode`. `cwd` is absolute. `session` is the host's session id, or an empty string
when the host has none.

The payload is the host's event object. The shim may leave out every field that is not in the tables below, and it must leave out
system prompts, message histories and tool lists. It never renames a field. A name that is not in the tables is ignored, so the shim should not send it.

Images and other content blocks that are not text stay in the list, because the adapter must know that they are there. The shim
replaces their `data` with an empty string.

### Pi

| `name` | `payload` | Reply effects and what the shim does |
|---|---|---|
| `session_start` | `{"reason": "startup" \| "reload" \| "new" \| "resume" \| "fork"}` | none |
| `before_agent_start` | `{"messageType": "user" \| "custom", "prompt": "…"}` | `inject`: return `{"message": {"customType": "context-mode-rs", "content": inject, "display": false}}` |
| `tool_call` | `{"toolName": "bash", "toolCallId": "t1", "input": {…}}` | `deny`: return `{"block": true, "reason": reason}` |
| `tool_result` | `{"toolName": "bash", "toolCallId": "t1", "input": {…}, "content": [{"type": "text", "text": "…"}], "details": {…}, "isError": false}` | `replace`: return `{"content": [{"type": "text", "text": text}], "details": details}`. `inject`: append one text block |
| `session_compact` | `{"reason": "manual" \| "threshold" \| "overflow"}` | none. The next `before_agent_start` gets the state block |

Pi shows the last 2,000 lines or 50 KB of a shell output. `details.truncation` then has `truncated: true`, the shown text in `content` and the
size of everything in `totalBytes`. `details.fullOutputPath` names a file `pi-bash-….log` with all of it, which the hook reads.

`cwd` is `ctx.cwd` and `session` is `ctx.sessionManager.getSessionId()`. A `before_agent_start` with `messageType: "custom"` has no prompt and can be
skipped. Parallel calls each have their own `tool_call`.

### OMP

The names and payloads are the same as on Pi, with these differences:

| `name` | Difference |
|---|---|
| `before_agent_start` | There is no `messageType`. `{"prompt": "…"}` is enough |
| `session_compact` | There is no `reason`. `{}` is enough |
| `session_start` | `{}` is enough. A missing `reason` counts as `startup` |

A shortened shell output has `details.meta.truncation`. It names an artifact of the session and no file, so such a result is stored as it is and not
replaced.

### OpenCode 1

A hook function gets two arguments. The shim sends them as `{"input": …, "output": …}`. `session` is `input.sessionID`, and `cwd` is the plugin
input's `directory`.

| `name` | `payload` | Reply effects and what the shim does |
|---|---|---|
| `chat.message` | `{"input": {"sessionID", "messageID"}, "output": {"parts": [{"type": "text", "text": "…", "synthetic": false}]}}` | `inject`: append a part `{"type": "text", "text": inject, "synthetic": true}` |
| `tool.execute.before` | `{"input": {"tool": "bash", "sessionID", "callID"}, "output": {"args": {…}}}` | `deny`: throw an `Error` with `reason`. `rewrite`: replace the fields of `output.args` with those of `input` |
| `tool.execute.after` | `{"input": {"tool", "sessionID", "callID", "args": {…}}, "output": {"title", "output": "…", "metadata": {…}}}` | `replace`: set `output.output`. `inject`: append to `output.output` after an empty line |
| `session.created` | `{"type": "session.created"}` | none |
| `experimental.session.compacting` | `{"input": {"sessionID"}}` | `inject`: push to `output.context` |

A shortened output has the path of a file in `tool-output` as `metadata.outputPath`. The shell tool shows the end of the output behind a note with that
path, and the other tools show the start in front of one. The hook reads the file.

### OpenCode 2

A hook gets one event object. `session` is `sessionID`.

| `name` | `payload` | Reply effects and what the shim does |
|---|---|---|
| `prompt` | `{"sessionID", "messageID", "prompt": {"text": "…"}}` | `inject`: keep it for the turn and add it as a text part to `system` in the `context` hook |
| `execute.before` | `{"tool", "sessionID", "id", "input": {…}}` | `deny`: fail the call with `reason`. `rewrite`: set `input` |
| `execute.after` | `{"tool", "sessionID", "id", "input": {…}, "status": "completed" \| "error", "result": …, "error": {"message"}}` | `replace`: replace the text of `result` and keep its other fields. `inject`: append one text block |
| `compaction` | `{"sessionID"}` | `inject`: append a text part to `system` |

Both OpenCode compaction events decode to a session start with source `compact`, because the reply itself carries the state block.

## Rules from the agent's own settings

`user_rules` gives every deny and ask rule that the user wrote for the agent. The policy crate matches them. Each agent has its own notation, so the
adapter rewrites every pattern into one notation, the one of Claude Code:

| Rule is about | Pattern | Meaning |
|---|---|---|
| Shell | `git push *` | `*` is any text. A single ` *` at the end also matches the bare command. `ls:*` means `ls *`. Without `*` the command must be equal |
| Read, edit, search | `src/**`, `./x`, `/x`, `//etc/x`, `~/x` | gitignore syntax. `//` starts at the root, `~/` in the home directory, `/` in `UserRule::base`, and everything else below `UserRule::base` |
| Fetch | `domain:example.com`, `domain:*.example.com` | The host of the URL |
| Any other tool | no pattern | `RuleTool::Named` may contain `*`, for example `mcp__github__*` |

An agent can have a rule that this notation cannot express, for example a regular expression or a deny rule with an exception. The
adapter then returns an **ask** rule with a wider pattern. Our own runs refuse on an ask rule, so they stay safe. The hook does not enforce it on agents that
cannot ask, so the agent's own tools keep working and the agent applies its own exact rule.

| Agent | Files | What is read |
|---|---|---|
| Claude Code | `/etc/claude-code/managed-settings.json` and `managed-settings.d/*.json`, `$CLAUDE_CONFIG_DIR/settings.json` (default `~/.claude`), `.claude/settings.json`, `.claude/settings.local.json` | `permissions.deny`, `permissions.ask` |
| Codex | `$CODEX_HOME/rules/*.rules` (default `~/.codex`), `.codex/rules/*.rules` | `prefix_rule` with `forbidden` (deny) or `prompt` (ask) |
| Gemini | `/etc/gemini-cli/policies/*.toml`, `~/.gemini/policies/*.toml`; `settings.json` in `/etc/gemini-cli`, `~/.gemini` and `.gemini` | `[[rule]]` with `deny` or `ask_user`; `tools.exclude`, `tools.confirmationRequired` |
| Qwen | `/etc/qwen-code/settings.json`, `~/.qwen/settings.json`, `.qwen/settings.json` | `permissions.deny`, `permissions.ask`, `tools.exclude` |
| VS Code | `settings.json` of the user and `.vscode/settings.json` | `chat.tools.terminal.autoApprove` entries that are `false` (ask) |
| Kiro | `~/.kiro/settings/permissions.yaml` | `rules` with effect `deny` or `ask` |
| ZCode | `~/.zcode/cli/config.json`, `zcode.json`, `.zcode/config.json` | `permission.disallowedTools` (deny) |
| OpenCode | `opencode.json` and `opencode.jsonc` in `~/.config/opencode` and the project | `permission` |
| Copilot CLI, Pi, OMP | none | These agents have no file with deny or ask rules |

OpenCode lets a project override the user. Our own tools do not: the rules of the user's files and of the project's files are read separately and all
apply.

A missing file is fine. A file that exists and cannot be read or parsed is an error, and our tools then refuse to run code.

## Subagents

A call belongs to a subagent when the event has `agent_id` (`agentId` on Copilot CLI). Claude Code also sets `agent_type` on a main
thread that was started with `--agent`, so `agent_type` alone means nothing. Gemini, Kiro, ZCode, Pi, OMP and OpenCode do not
mark calls of a subagent.

The route says how the subagent can get stored output back. The adapter reads the tool list of the agent definition:

1. A known built-in type with all tools, or a definition without a `tools` list: our tools.
2. A definition whose list, minus `disallowedTools`, has one of our tools: our tools. Else a shell tool: shell. Else a read tool: read. Else none.
3. No definition found: the call itself is the evidence. A shell call proves a shell, a read call proves a read tool, and anything else proves nothing.

| Agent | Definitions | Built-in types with all tools |
|---|---|---|
| Claude Code | `.claude/agents/**/*.md`, then `~/.claude/agents/**/*.md`, matched by `name` | `general-purpose`, `claude`, `Explore`, `Plan` |
| Codex | `.codex/agents/*.toml`, then `$CODEX_HOME/agents/*.toml`. They inherit the MCP servers | `default`, `worker`, `explorer` |
| Qwen | `.qwen/agents/**/*.md`, then `~/.qwen/agents/**/*.md` | `general-purpose` |
| Copilot CLI, VS Code | `.github/agents/*.agent.md`, then `~/.copilot/agents/*.agent.md` | none |

## Project and session of an MCP server

Each agent has one source for the project directory. `--workspace <dir>` on the server's command line always wins, because setup
only writes it for agents that fill it in.

| Agent | Project directory | Session id |
|---|---|---|
| Claude Code | `CLAUDE_PROJECT_DIR` | `CLAUDE_CODE_SESSION_ID` |
| ZCode | `ZCODE_PROJECT_DIR`, else the working directory | `ZCODE_SESSION_ID` |
| VS Code | `--workspace ${workspaceFolder}`. Missing is an error | none |
| Codex, Gemini, Qwen, Copilot CLI, Kiro | Working directory of the server | none |
| Pi, OMP, OpenCode | Each bridge message has its own `cwd` and `session` | the same |

A session id in the environment is the one at server start. It can be old after `/clear`. Where the table says none, the
server uses the session that the hooks recorded, if only one fits (RE-1).

## Limits

- Copilot CLI drops the output of prompt hooks. The state block after a compaction is encoded for the prompt as the specification says, but the
  current version of the agent does not show it to the model.
- Workspace rules of Kiro are in `~/.kiro/workspace-roots/<hash>/`. The hash function is not documented, so these rules are not read.
- Deny rules that are given on a command line (`--disallowedTools`, `--deny-tool`) or come from a management server are not in a file and
  cannot be seen.
