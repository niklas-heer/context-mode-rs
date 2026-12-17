# Behaviour specification

This file says what the program must do. It is written from scratch, after reading the public
design documents and end-to-end test names of `mksglu/context-mode` 2.2.21 (commit `a8e3eb4`).
That project is licensed under the Elastic License 2.0. No source, prompt text, fixture or test code
from it may enter this repository. See `docs/provenance.md`.

Requirement ids (`EX-3`, `HK-7`) are stable. Tests name the ids they cover.

## 1. Purpose

Coding agents fill their context window with long tool output. This program keeps that output in a
local, searchable store and gives the agent only the part it needs, plus an exact way to get the
rest. It works through two channels:

- **Hooks**: the agent runs our binary around its own tool calls. We can allow, deny, rewrite or
  replace, depending on what the agent supports.
- **MCP tools**: the agent calls nine `ctx_*` tools that run code, index, search and report.

## 2. Constants

| Name | Value | Meaning |
|---|---|---|
| `OUTPUT_CAP` | 16,384 B | Largest tool reply, and the size above which an unbounded file read is denied |
| `REPLACE_TRIGGER` | 4,096 B | A tool result larger than this may be replaced |
| `REPLACE_BUDGET` | 1,024 B | Default excerpt in a replacement. The policy may change it |
| `TRIGRAM_MAX` | 8 MiB | Larger texts get no trigram index |
| `STATE_BUDGET` | 2,048 B | Compaction state block and `ctx_resume` |
| `POINTER_MIN` | 640 B | A journal row larger than this is shown as a pointer |
| `REPORT_CAP` | 4,096 B | `ctx_doctor` reply |
| `EXEC_TIMEOUT` | 600,000 ms | Default and maximum run time |
| `CHUNK_MAX` | 4,096 B | Largest index chunk |
| `SNIPPET_MAX` | 800 B | Largest search snippet |
| `SEARCH_HITS` | 5 | Hits per query in one reply |
| `RRF_K` | 60 | Reciprocal rank fusion constant |
| `SYNC_INDEX_MAX` | 16,384 B | Larger hook payloads are stored at once and indexed later |
| `RECALL_BUDGET` | 1,024 B | Earlier rows added to a prompt after a compaction |
| `CAPTURE_MAX` | 64 MiB | A run that prints more is stopped. The reply says so, and what was captured is kept |
| `RETENTION_DAYS` | 14 | Project store with no live owner and no access for this long may be deleted |

**No lossy cut.** A reply may be shorter than the content only if the full content is stored first
and the reply names the exact call that returns the rest. Cuts fall on chunk or code-point borders.

## 3. MCP server

- **MC-1** JSON-RPC 2.0 over stdio, one message per line. Only protocol messages go to stdout.
- **MC-2** Serves `initialize` clients (2024-11-05, 2025-03-26, 2025-06-18, 2025-11-25) and stateless
  2026-07-28 clients (`server/discover`; results carry `resultType`, `ttlMs` and `cacheScope`). Both get the same instruction bytes and the same tool list.
- **MC-3** `tools/list` returns nine tools in this order: `ctx_execute`, `ctx_batch`, `ctx_index`,
  `ctx_search`, `ctx_resume`, `ctx_stats`, `ctx_doctor`, `ctx_upgrade`, `ctx_purge`. The bytes are the same on every call.
- **MC-4** Instructions ≤ 2,048 characters; the first line stands alone. Each description ≤ 1,024
  characters. All descriptions and schemas together ≤ 8,000 characters. Bare tool names only. Calm tone.
- **MC-5** `ctx_search`, `ctx_resume`, `ctx_stats`, `ctx_doctor` carry `readOnlyHint: true`.
  `ctx_execute` carries `_meta["anthropic/alwaysLoad"] = true`.
- **MC-5b** `ctx_purge` and `ctx_upgrade` carry `destructiveHint: true`. Hooks answer `ask` for them on agents that support it.
- **MC-5c** `ctx_execute` and `ctx_batch` carry `destructiveHint: false` and `openWorldHint: false`, because a run keeps no changes and has no
  network. When the user's config allows writes, network access or runs without a sandbox, the hints say so.
- **MC-6** Unknown argument fields are rejected with `UNKNOWN_FIELD` and the field name. Argument
  errors use `INVALID_ARGS`. All tool errors are results with `isError: true` and one line that names the fix.
- **MC-7** `notifications/cancelled` stops a running call and its process tree within 1 s.
- **MC-8** The agent id comes from the `--agent` flag, never from `clientInfo`.
- **MC-9** If the store cannot open, the server still answers; `ctx_doctor` explains the failure.

Lifecycle:

- **LC-1** Exit within 2 s of stdin EOF. Running children are killed first. If stdin is a terminal, do not exit on idle.
- **LC-2** Idle server: no timers that scan, no periodic database opens, no spawned processes, CPU ≤ 1 %.
- **LC-3** No process spawn before `initialize` is answered. Never changes its own working directory.
- **LC-4** If the parent process dies, the server exits within 5 s.
- **LC-5** Each server writes `owners/<id>.json` with its pid and process start time, and removes it on exit. WAL checkpoint on close is best effort.

## 4. Tools

### ctx_execute `{language, code, file?, source?, intent?, timeoutMs?, background?, summary?, network?, write?}`

- **EX-1** Runs `code` in the OS sandbox (section 8) with the caller's worktree as working directory.
  Languages: `shell`, `python`, `javascript`, `typescript`, `powershell`, `ruby`, `perl`, `go`, `php`, `lua`, and
  `morrow` (in process, section 8). An unknown or missing runtime gives one line that names it.
- **EX-2** `file` is made available as `CTX_FILE`. It must be inside a worktree of the project (checked by path component after symlink resolution).
- **EX-2b** `source` names a stored text by handle or label. The run gets it on standard input and as a read-only file in `CTX_SOURCE`, so stored output can be processed again without running the command again. Same project only.
- **EX-3** First line: `exit <code> · <bytes> B · sandbox <tier>`. Then output. Output over `OUTPUT_CAP`, or any output with `intent` set that is over `REPLACE_TRIGGER`, is stored, and the best matching whole chunks come back with a `ctx_search` line for the rest.
- **EX-4** Every output of at least 1 chunk is indexed under a label built from the tool and the first code line.
- **EX-5** Exit 1 of `grep`-like commands with empty stderr is not an error. Exit 1 with stderr text is an error.
- **EX-6** `timeoutMs` above the maximum is an argument error. On timeout or cancel the whole process tree dies, also when it ignores SIGTERM or started its own session.
- **EX-7** Environment is an allowlist. `NODE_OPTIONS`, `LD_PRELOAD`, `BASH_ENV`, `PYTHONSTARTUP` and secret-looking variables never reach the child.
- **EX-7b** `PATH` has only absolute directories outside the worktree. Python and PowerShell run in UTF-8 mode.
- **EX-8** `background: true` returns a job handle at once, which is the label of the output. The output is stored when the job ends and can be searched by the handle. The same timeout applies. Jobs end with the server.
- **EX-9** Working when the worktree directory was deleted: one line that says so, no stack trace.
- **EX-10** Output that is not valid UTF-8 is decoded with replacement characters and never breaks a reply.
- **EX-11** The user's own deny and ask rules and the active policy check the code before it runs. The check uses the original text. A read rule counts when it names the given file or directory, and when it names what is behind a link. If the rules cannot be read, the run is refused.
- **EX-12** Changes to the worktree are dropped by default (SB-2). The reply then says which files changed, at most 5 names and a count. `write: true` keeps them, when the user's config allows it.
- **EX-13** `summary` is a short label that the model gives the run. It becomes part of the source label.
- **EX-14** A timeout, a cancel or a lost connection never leads to an automatic second run.

### ctx_batch `{commands[], queries[], network?, write?}`

- **BA-1** Runs each shell command in the sandbox, at most 4 at a time, and indexes each output. One timeout bounds the whole call. A failing command does not stop the others.
- **BA-2** Answers each query over the outputs of this call first, then over the session, or over the worktree when the session is not known. A chunk is returned once per call, also when several queries match it.
- **BA-3** A footer lists each command with its exit code and size. Byte share per query keeps the reply under `OUTPUT_CAP`.

### ctx_index `{path | content | url, source?}` (exactly one of the first three)

- **IX-1** A folder walk respects nested `.gitignore` with negation, `**` matching zero directories, skips binary files and `.git`, and does not follow links that leave the project.
- **IX-2** Markdown is chunked by heading with the heading path as title. Fenced code (also nested fences) and tables (also tables without body rows) are never split unless they alone exceed `CHUNK_MAX`.
- **IX-3** JSON is chunked by structure with the JSON path as title; plain text by line groups.
- **IX-4** HTML becomes Markdown-like text: scripts, styles, nav chrome are dropped, headings, lists, links, tables and code stay.
- **IX-5** URL fetch honours `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`. Every hop is checked against private, loopback, link-local and metadata addresses after name resolution, and the checked address is the one connected to. The user's rules and the policy are asked about the URL of every hop, too. Limits: 10 redirects, 20 MB, 30 s. Errors are one line.
- **IX-6** Every stored text gets an immutable handle (`s12`). Indexing the same label again makes the new text the one the label finds, atomically. The old handle still reads the old text. The labels `decision` and `prompt` are reserved: a user label is stored as `decision (user)`.
- **IX-7** Content identical to what is stored is not indexed twice.

### ctx_search `{queries[], scope?, source?, offset?, sort?, after?}`

- **SE-1** Scope `session`, `worktree` (default) or `project`.
- **SE-2** Relevance: Porter BM25 with title weight 5 and body weight 1. For `worktree` and `project`, the BM25 list and a recency list are fused with RRF (k = 60). Rows of the current session come first, then the current worktree, then others. Equal scores keep insertion order.
- **SE-3** Identifiers and paths also match by trigram (substring). When a word has no match, the closest indexed word within edit distance 1 (2 for words of 8+ letters) is tried and the reply says so. The comparison uses whole words and not stems: `authentiction` finds `authentication`.
- **SE-4** Snippets are at most `SNIPPET_MAX`, centred on the match, on code-point borders, and keep a fenced block whole when it fits.
- **SE-5** A reply shows the source name of each hit. Hits repeated across queries are shown once. A `More:` line gives the exact next call.
- **SE-6** No hits: the reply states the scope and how many sources were searched. If the call names one `source`, the reply is its ordered text from the start instead.
- **SE-7** `sort: "timeline"` merges stored sources, journal rows and the agent's memory files, oldest first by UTC time, paged by `after`: epoch milliseconds, or the cursor `<ms>.<rank>` from a `More:` line. Rows with equal times are never lost or repeated. Empty `queries` is allowed. A memory file counts as a read: the user's rules apply to its name and to the file behind a link, and a memory file in the project that links out of the project is left out.
- **SE-8** `offset` with `timeline`, `after` with `relevance`, and negative values are `INVALID_ARGS`. Zero is accepted.
- **SE-9** `source: "decision"` searches decision rows only. `source: "prompt"` searches prompts.
- **SE-10** Ordered read: `queries: [""]` with a `source` returns the stored text in order, `OUTPUT_CAP` per page, `offset` in bytes. The header is its own content block, and the page is the next block, so the pages joined together equal the stored text byte for byte.
- **SE-11** Works for accented Latin, Cyrillic and CJK text, including CJK words of two characters.
- **SE-12** p95 ≤ 30 ms with 20,000 chunks.

### ctx_resume `{session?, seq?, offset?}`

- **RE-1** Without `seq`: the state block of section 6, at most `STATE_BUDGET`. With `seq`: that journal row in full, `OUTPUT_CAP` per page with `offset`. A number is valid for the whole project, because search and the timeline also show rows of other sessions. With `session` too, only a row of that session is found. An empty `session` means the current one. When the agent does not tell the server its session, the server uses the one that the hooks recorded, if only one fits: the only session of that agent and worktree that was active, or that began, since the server started. `ctx_purge` never uses such a guess.

### ctx_stats `{}`

- **ST-1** Saved bytes = bytes produced − bytes returned to the agent. Shown for this session, this project and all projects, per tool and per agent. Never claims time or money.
- **ST-2** Opens other project stores read only and does not change their modification time.
- **ST-3** No calls yet: zero rows, no error. Repeated reports of one call count once. A tool call counts for the session that made it.

### ctx_doctor `{}` and ctx_upgrade `{mode?, confirmDelete?}`

- **DR-1** One table row per check with PASS, WARN or FAIL. A FAIL has a cause and one fix.
- **DR-2** Checks: version, sandbox tier with a real probe, host config entry, hooks registered, hook round trip and its time, hook seen in the journal, double registration (also the original context-mode next to ours), project and worktree, database integrity, schema version, index counts, policy state, runtimes.
- **DR-3** An empty index is a WARN, never a FAIL. A report over `REPORT_CAP` is stored whole and the reply keeps every FAIL row.
- **UP-1** `upgrade` regenerates only our own entries in the agent's config and keeps user values such as hook timeouts. It prints how to update the binary and does not download anything.
- **UP-2** `uninstall` removes our entries, answers, and then ends the server and removes its owner file. It deletes stored data only with `confirmDelete: true`.

### ctx_purge `{session | source | project}` (exactly one)

- **PU-1** Deletes the selected rows from every table and index, and says how many. `project: true` empties the project store. Other projects are untouched.

## 5. Hooks

Canonical events: session start, user prompt, before tool, after tool, before compaction.

- **HK-1** Reads one JSON event on stdin, writes the agent's native reply, and exits. Any internal error lets the tool call continue and never prints a broken reply. Input is limited to 64 MiB.
- **HK-1b** Order inside a hook: mandatory rules on the original input, redaction, policy on redacted facts, store. One transaction holds all rows of the event. Only the count of saved bytes follows in its own, because it needs the size of the excerpt.
- **HK-1c** When our own rules cannot be read, the hook lets the agent continue, because the agent still applies its own rules to its own tools. Our tools refuse instead (EX-11).
- **HK-2** Our own `ctx_*` calls pass through. Calls to other MCP servers are only handled after the run, when large.
- **HK-3** Before tool:

| Call | Decision |
|---|---|
| Matches a deny rule in the user's own agent settings | deny, always, and cannot be switched off by a policy |
| Web fetch tool | deny, name `ctx_index` with the URL, then `ctx_search`. Hosts in `fetch.allow_hosts` and `claude.ai` pass |
| Read without offset and limit, file over `OUTPUT_CAP` | deny, name a ranged read and `ctx_execute` with `file` |
| Read with offset or limit | allow at any size |
| Read of an image, a PDF, a notebook or another file that the agent renders itself | allow |
| `cat`, `head`, `tail`, `sed -n`, `less`, `more`, `bat`, `jq` of one file over `OUTPUT_CAP` without a bound | same as Read |
| On agents that cannot replace output: `curl`/`wget` or inline HTTP whose body reaches stdout, and Gradle, Maven, sbt builds | deny, name the ctx alternative |
| Everything else | allow |

- **HK-4** The shell is parsed, not matched with patterns. Wrappers are opened: `sudo`, `env`, `FOO=1 cmd`, `rtk proxy`, `time`, `nice`, `nohup`, `timeout`, `xargs`, `command`, `exec`, `bash -c`, `sh -c`, `eval`, `$( )`, backticks, process substitution, `case`, loops, functions. A heredoc body, a quoted string or a grep pattern that contains `curl` is not a call to curl. A body written to a file, or piped into `head -c N`, `wc`, `grep -c` or a scalar `jq`, does not reach stdout. `head` and `tail` with more than 1,000 lines or 16 KiB count as printing the whole file.
- **HK-5** When the command cannot be parsed, a user deny rule that could match wins; otherwise allow.
- **HK-6** After tool: a result over `REPLACE_TRIGGER` is stored in full. On agents that can replace output, the agent gets an excerpt, the stored size, and the exact `ctx_search` calls (ranked and ordered). Bounded reads, instruction and skill files, errors, non-text results and results that a subagent could not get back stay whole. When the agent sends only the start of an output and names a file with all of it, as Claude Code, Pi and OpenCode do, the whole text is stored. The file counts only when it is where the agent keeps such files, has the size that the agent names (of the bytes or of the decoded text), and holds the text that the agent sent. Otherwise the result stays as it is, so that the agent's own note about the file stays too.
- **HK-6b** The excerpt of a command's output holds its last two lines and lines about a problem (with words such as error, warning or failed). Of those, one of each kind comes first and the rare kinds before the common ones. The text around it says how many such lines there are, or that there are none. For other results the excerpt is the part that fits the call best.
- **HK-7** Lost bet: when the agent pages back most of a replaced output, the same command or file is not replaced again in that session.
- **HK-8** Subagents (the event has a subagent id) get the same budget. The named alternative is always one that the subagent can call: ctx tools, else a wrapper command for its shell, else a ranged read, else the output stays whole. A main thread started with an agent type is not a subagent.
- **HK-9** Denials are decided per call, so every call in a parallel batch is checked.
- **HK-10** Journal rows: prompt, edit, command (with exit code, also from `ctx_execute` and `ctx_batch`), tool error, indexed source, decision. A decision row is written only for an answer to the agent's question tool or when the next prompt repeats one offered option. Of a subagent's calls, only edits and the success of a command that failed before give a row. The subagent reports the rest to the main thread itself. A question of a subagent offers no options to the next prompt, because that prompt is for the main thread.
- **HK-10b** A prompt that the agent itself wrote, such as a finished task notification, is stored as a source and is not a `prompt` row.
- **HK-11** Budget: p95 under 10 ms for small events and under 20 ms for a 1 MiB result, process start included, on the reference Linux machine.
- **HK-12** Redaction runs before anything is stored or recorded. Secrets found by the rules are replaced with `[redacted:<kind>]`. All of a secret goes, however long it is.

## 6. Session state and compaction

- **CS-1** The state block is a pure function of the session's journal rows. Same rows, same bytes. No clock, no model call.
- **CS-2** Sections in order: last request (always kept), open errors, changed files, decisions, earlier requests, indexed sources.
- **CS-3** An error is open until the same command or input succeeds later.
- **CS-4** Integer score: weight (error 900, decision 700, prompt 500, edit 400, index 200) × recency with a half-life of 4 turns and a floor of 25 % × (1 + ⌊log2(repeats)⌋). Selection is greedy by score per byte, with a factor 0.7 per line already taken from the section, under `STATE_BUDGET`.
- **CS-5** A row over `POINTER_MIN` appears as `#<seq> (<n> B) ctx_resume(seq: <seq>)`.
- **CS-6** Rows of other sessions never appear. 10,000 rows still give a block within the budget.
- **CS-7** Delivery once per compaction: at session start with source `compact` (Claude Code, Codex, Qwen, ZCode); as a pending flag delivered at the next prompt (Gemini, Copilot CLI, VS Code, Pi, OMP); in the compaction or context event (OpenCode); not possible on Kiro.
- **CS-8** After a compaction, each prompt also gets matching earlier rows (at most 1,024 B, each row once). A row that is in the state block of the same prompt is not repeated. Without a compaction, nothing is injected.
- **CS-9** Text is framed as data, never as a user message or an instruction.

## 7. Storage and identity

- **SQ-1** One SQLite file per project: `<home>/projects/<key>/context.db`. Lock files are in `<home>/locks/`. `<home>` is `$CONTEXT_MODE_RS_HOME`, else `~/.context-mode-rs`. Directories are 0700, files 0600.
- **SQ-2** The key is a hash of the real path of the git common directory, so all worktrees share a store. Every row also has its worktree, session and agent. Without git, the key is the real path of the working directory. An empty `.git` directory is no repository.
- **SQ-3** Project source per agent is one named place (environment variable, payload field or working directory). A missing source is reported, not guessed.
- **SQ-4** WAL, `busy_timeout` 5 s, writes start with `BEGIN IMMEDIATE`. Four servers plus hooks on one store: no busy error reaches the user, `integrity_check` is ok.
- **SQ-5** Migration runs once under the write lock. A newer schema than the binary gives a clear error. A missing store file in a running server gives `DB_GONE`.
- **SQ-6** A corrupt store is renamed by `doctor --fix`, never deleted.
- **SQ-7** Cleanup deletes a project store only when no owner is alive and it is older than `RETENTION_DAYS`. Check and deletion happen under one lock.

## 8. Sandbox

- **SB-1** Linux tier `bwrap`: new user, mount, pid, ipc, uts, cgroup and network namespaces; read-only system directories; private `/tmp`, `/dev`, `/proc`; a private empty home; new session; dies with its parent.
- **SB-2** The run sees a private writable copy of the worktree (an overlay). Its changes are dropped at the end, so a run has no side effects and is safe to approve automatically. `.git` is readable. With `write: true` and `sandbox.allow_write` in the user's config, changes persist, except that these parts stay read-only: a `.git` file of a linked worktree, `.git/hooks`, `.git/config`, `.gitmodules`, and agent configuration (`.claude`, `.codex`, `.gemini`, `.qwen`, `.kiro`, `.vscode`, `.mcp.json` and similar), because code that runs outside the sandbox reads them. Agent configuration and nested repositories that exist anywhere else in the worktree are read-only too, except inside `node_modules`. The reply names each changed file that a program outside may execute (`.gitattributes`, `.envrc`, `.cargo/config.toml`, `mise.toml`, `package.json`, `build.rs`, `Makefile` and similar).
- **SB-2b** A protected path that does not exist cannot be created either. A protected path that is a symlink stops the run, and so does a hard link in the worktree to a protected file. In a linked worktree this includes the git configuration outside of it. A link in a protected directory, such as a git hook that leads to a script of the project, makes its target read-only. It stops the run when the target is missing or lies behind another link. When `.git` is a file that names a git directory in the worktree, that directory is read-only, and the same two cases stop the run. A worktree with over 1,000,000 files stops the run too, and so does a directory of the user that cannot be read. Such a directory of another user is read-only for the run.
- **SB-3** Not visible at all: our whole data directory (store, config, policy), SSH and GPG keys, cloud and package registry credentials, browser data, the agent's login files, the Docker and D-Bus sockets. A project that is or contains the home directory, or lies inside a credential directory, gets no runs at all.
- **SB-4** Toolchain directories in the home (for example `~/.cargo/bin`, `~/.rustup`, mise, nvm, pyenv) are mounted read-only.
- **SB-5** No network by default. `network: true` needs `sandbox.allow_network` in the user's config and the policy's consent. A run that fails because of this says so in one line.
- **SB-6** Limits: wall time, memory, processes, file size, open files, core dumps off, output bytes captured. A cgroup holds the memory and process limits where systemd offers one. Without it, doctor says that these limits are missing. `RLIMIT_AS` and `RLIMIT_NPROC` are not used: the first breaks Node.js, the second counts all processes of the user.
- **SB-7** seccomp filter blocks, among others, `ptrace`, `mount`, `bpf`, `keyctl`, `userfaultfd`, `perf_event_open`, `io_uring`, new namespaces and `TIOCSTI`, and every foreign system call ABI. The order is: limits, drop capabilities, no-new-privileges, Landlock, seccomp, then the interpreter. Unix sockets need Landlock ABI 9, which lets a run reach only the sockets it made itself. Older kernels refuse all of them except socket pairs.
- **SB-7b** The child starts with an empty environment plus the allowlist, and with only stdin, stdout and stderr open. Host programs are never looked up through a path inside the worktree.
- **SB-8** Linux tier `landlock` when bubblewrap or user namespaces are missing: Landlock file and network rules, seccomp and limits. It needs Landlock ABI 6 (Linux 6.12), because with an older one a run could send signals to other programs of the user. The worktree is read-only and only a private temporary directory is writable. Weaker, and reported as such. With the network off, seccomp refuses IPv4 and IPv6 sockets, because Landlock only covers TCP. Where Landlock cannot tell the Unix sockets of the run from those of the host, seccomp refuses them, except for connected pairs of stream sockets. A process that starts its own session can outlive a cancel on this tier, and doctor says so. A failed tier is never retried with a weaker one within a call.
- **SB-9** No tier available: refuse with a one-line reason and fix. `sandbox.allow_unconfined = true` in the user's config (never in a project file) is the only way to run without isolation. Every such reply says `sandbox none`.
- **SB-10** Each result and `ctx_doctor` name the tier in use. Doctor runs a real probe.
- **SB-11** Language `morrow` runs in process with a fuel and memory budget. It can read files of the project through a host function and print. It has no other effects. It works on every OS.

## 9. Policy

- **PO-1** Morrow scripts decide: before-tool routing, after-tool replacement, redaction rules, thresholds, network and write requests, and compaction weights. A policy can only make the floor stricter. Each function declares its host calls with `uses [...]` and runs under fuel, memory and depth limits.
- **PO-2** The Rust host enforces a floor that no policy can weaken: user deny rules, path containment, the sandbox mount rules, redaction, network and write permission, resource limits, and reply caps.
- **PO-3** The default policy is built in. A user policy becomes active only through `policy activate`, which checks, tests and stores it by content hash. Editing the file afterwards changes nothing until the next activation. A repository cannot activate a policy.
- **PO-4** If the active policy traps or runs out of budget, the default policy decides, and doctor reports it.
- **PO-5** Recording: every policy run can be stored with its inputs, host replies, decision and cost. Redaction is applied to the inputs before the run, so a recording holds no raw secret and replays exactly. A recording names the program, the extractor version, the limits, and the decision after the floor. Programs stay available as long as a recording names them. Default: on, the last 2,000 runs, at most 16 MiB.
- **PO-6** `policy replay` runs recordings against the same policy and must give the same decisions. `policy impact <file>` runs them against a changed policy and lists each changed decision with the old and new value, grouped by cause. Each recording is compared with the program that made it. Exit 0: nothing changed. 1: a decision changed. 2: some recordings cannot be compared. 3: error. It never calls a tool.
- **PO-7** `policy inspect <id>` shows one recording: input, each host call, decision, matched rule, fuel.
- **PO-8** `policy rollback` activates the previous version.

## 10. Agents

Effects: R replace result, D deny, A ask, W rewrite input, I inject text.

| Agent | Hook channel | Effects used | Tools | `ctx_execute` is called |
|---|---|---|---|---|
| Claude Code | settings or plugin hooks | R D A I | MCP | `mcp__context-mode-rs__ctx_execute` |
| Codex | `$CODEX_HOME/hooks.json`. Setup explains how the user trusts them in Codex and never does it for them | D W I (R for MCP results) | MCP | `mcp__context_mode_rs__ctx_execute` |
| Gemini CLI | extension hooks | R D I | MCP | `mcp_context-mode-rs_ctx_execute` |
| Qwen Code | extension hooks | D A I | MCP | `mcp__context-mode-rs__ctx_execute` |
| Copilot CLI | `~/.copilot/hooks/context-mode-rs.json` | R D I | MCP | `context-mode-rs-ctx_execute` |
| VS Code | same file as Copilot CLI (one file, so a hook never fires twice; the event tells which of them sent it) | D A I | MCP | `mcp_context-mode-rs_ctx_execute` |
| Kiro | `~/.kiro/hooks/*.json` | D (exit 2, stderr) I (plain text) | MCP | `@context-mode-rs/ctx_execute` |
| ZCode | `~/.zcode/cli/config.json` | D I | MCP | `mcp__context-mode-rs__ctx_execute` |
| Pi | extension (thin JS) | R D I | registered by the extension | `ctx_execute` |
| OMP | plugin (thin JS) | R D I | registered by the plugin | `ctx_execute` |
| OpenCode 1 and 2 | plugin (thin JS) | R D W I | registered by the plugin | `ctx_execute` |

- **AG-1** One table row per agent holds names, paths, capabilities and the delivery path. Adapters only translate. No decision logic in an adapter or a shim.
- **AG-2** The matcher in a generated hook config names the agent's own shell, read, search, fetch and edit tools, its question tool, other MCP tools where results can be replaced, `ctx_purge` and `ctx_upgrade` where the agent can ask, and nothing else. Copilot CLI and VS Code share one file, so its matchers have the names of both.
- **AG-3** Each generated entry has a timeout and the absolute path of the binary.
- **AG-3b** Timeouts use the unit of the agent (seconds for Claude Code, Codex, Copilot CLI and VS Code; milliseconds for Gemini and Qwen). Failed tools are journalled also where the agent has a separate event for them (Claude Code `PostToolUseFailure`).
- **AG-3c** A replacement keeps the native metadata and shape of the result. OMP and Pi keep the host's own system prompt: text is appended, and on Pi it goes into a named section when the host has sections, and behind the prompt otherwise. Kiro's prompt hook prints nothing when there is nothing to say. Codex `Stop` events get an empty reply. OpenCode gets one stable system message, and its plugin exports both entry points (`server` for 1.x, `setup` for 2.x).
- **AG-4** The JS shims start one long-lived `bridge` process per host process and forward events and tool calls as JSON lines (`docs/bridge.md`). They restart it after a failure at the next turn, stop it on reload, and let the host continue when it is gone.

## 11. Setup

- **SU-1** `setup` lists found agents, shows the plan as a diff, writes, verifies, and rolls back byte for byte on failure. `--dry-run`, `--yes`, `--agents a,b`, `--json`, `--list`, `--print <agent>`, `--remove`.
- **SU-2** Second run changes nothing. `--remove` restores the original bytes when the file was not edited since, and otherwise removes only our entries. A plugin file that the user edited is kept next to it as `<name>.edited` when setup replaces or removes it, also when the edit changed the first line.
- **SU-3** JSONC comments, key order, unknown keys, other servers and other hooks survive. A file that does not parse is never written.
- **SU-4** Writes go to a temp file and are renamed, under a lock. Symlinked config files keep their link.
- **SU-5** Never writes instruction files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `QWEN.md` and others).
- **SU-6** Without a terminal and without `--yes`: exit 2 and say why.
- **SU-8** Upgrade of the OMP plugin never touches `~/.pi`. Codex hooks count as enabled when the feature key is absent.
- **SU-7** A missing agent is `skipped`, not an error.
- **SU-9** When `CONTEXT_MODE_RS_HOME` names another data directory during setup, every written entry carries it as `--home`. So the hooks, the server and the plugins use that directory also when the agent does not pass the variable on. Later runs of setup and `upgrade` without the variable keep the directory that the entry names. To go back to the default, remove the entries and run setup again.
