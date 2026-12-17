# context-mode-rs

> **Archived experiment (stopped on 2026-12-17).** We stopped work on this prototype. This repository stays public as an archive of the code and measurements. See [the stop decision](decisions/2026-12-17_222535526_stop-the-prototype.md).

`context-mode-rs` is a clean-room Rust rebuild of [mksglu/context-mode](https://github.com/mksglu/context-mode). That Node.js tool keeps long tool output out of a coding agent's context window (the text a model can see at once). We built a single Linux binary from public documentation and used none of the original project's code ([provenance rules](docs/provenance.md)).

## Findings

Real-model runs showed that today's Claude Code and Codex already shorten long output well enough on their own. Neither this tool nor the original saved money on most tasks. One sentence in `AGENTS.md` telling the model to filter long output did about as well:

- **Claude Code (Sonnet 5.5):** None of the four tasks got cheaper with our tool. Finding failures in a 470 KB log cost $0.053 with it versus $0.052 without. Reviewing eight commit diffs cost $0.174 versus $0.137. Claude Code already saves output over 30 KB to a file, and the model filters output by itself.
- **Codex short tasks:** Either tool made short tasks 50% to 100% more expensive. Their instructions and tool list add about 10,000 uncached tokens.
- **Codex long session and deploy check:** Codex does not report dollar prices, so we measured weighted price units. In a session with eleven outputs of up to 15 KB, the original saved 56% (29.9k versus 67.6k). One sentence in `AGENTS.md` lowered the cost to 39.0k with no tool. That sentence also fixed missed warnings on the deploy task (4 of 4 runs caught the warning, up from 3 of 6).

Full tables and setup details are in [docs/benchmarks.md](docs/benchmarks.md#with-a-real-model) and [Against the original, and with Codex](docs/benchmarks.md#against-the-original-and-with-codex).

## Reusable parts

The full tool is archived, but four parts of the codebase may be useful in other Rust projects:

- **Linux sandbox** ([crates/cm-sandbox/src/linux/](crates/cm-sandbox/src/linux/)): Isolates commands with `bubblewrap` (`bwrap`), Linux Landlock (`landlock.rs`), and seccomp (`seccomp.rs`), using no `unsafe` Rust. Writes go to a temporary overlay and vanish on exit. When writes are allowed, `protect.rs` keeps `.git` and agent config directories read-only.
- **Shell-command parser** ([crates/cm-policy/src/shell/](crates/cm-policy/src/shell/)): Parses shell commands into structured calls, including wrappers, substitutions, and function bodies. It extracts arguments, file reads and writes, and HTTP hosts so policy rules inspect parsed facts instead of raw text.
- **Secret redaction** ([crates/cm-policy/src/redact.rs](crates/cm-policy/src/redact.rs)): Scans text in one pass without regular expressions and replaces known tokens with `[redacted:<kind>]`. Hooks call it through [crates/cm-hook/src/redaction.rs](crates/cm-hook/src/redaction.rs) before text reaches the policy, journal, or database.
- **Morrow policies and replay** ([crates/cm-policy/src/](crates/cm-policy/src/)): Runs rules written in [Morrow](https://morrow-lang.org/), a small scripting language (`engine.rs`, `runner.rs`). It records redacted decisions and replays them against an edited policy (`library.rs`) to preview changes before activation.

## What it does

`context-mode-rs` runs as a local MCP (Model Context Protocol) server and as agent hooks. A hook is a command that a coding agent runs before and after each tool call.

- **Shortens tool output:** After a tool call, the hook saves the full output in a local SQLite database. It returns a short excerpt with calls to search or read the rest.
- **Sandboxes model-written code:** `ctx_execute` and `ctx_batch` run code with no network and no home directory. Writes go to an overlay copy of the project and vanish on exit.
- **Searches stored text:** `ctx_search` matches words, identifier parts, and typos across stored output, including Chinese, Japanese, and Korean text.
- **Restores session state:** After an agent compacts its context window, the hook returns the session goal, decisions, open errors, and changed files.
- **Supports editable policies:** Policy scripts decide what to block, shorten, or redact. The tool records each decision, and `policy impact` shows which recorded decisions an edit would change.

Supported agent formats: Claude Code, Codex, Gemini CLI, Qwen Code, Copilot CLI, VS Code, Kiro, Z Code, Pi, OMP, and OpenCode.

## Try it

Requires Linux, Rust 1.100, and `bubblewrap` for the full sandbox.

```sh
cargo build --release
install -Dm755 target/release/context-mode-rs ~/.local/bin/context-mode-rs

context-mode-rs setup --list       # list detected agents
context-mode-rs setup --dry-run    # show planned config changes
context-mode-rs setup              # write entries after confirmation
context-mode-rs doctor             # check the setup
context-mode-rs setup --remove     # remove only our entries
```

Stored output, recordings, and settings live in `~/.context-mode-rs`.

To edit and check policy rules before activating them:

```sh
context-mode-rs policy init my.mr        # export the built-in policy
context-mode-rs policy check my.mr       # compile and run its tests
context-mode-rs policy impact my.mr      # show recorded decisions that would change
context-mode-rs policy activate my.mr    # switch to the new policy
context-mode-rs policy rollback          # revert to the previous policy
```

A policy cannot disable fixed protections: the agent's own deny rules, sandbox boundaries, and built-in secret redaction. Allowing network access or lasting writes in the sandbox also requires opting in inside `~/.context-mode-rs/config.toml` (a project cannot set these):

```toml
[sandbox]
allow_network = true
allow_write = true
```

## Speed

Both programs ran in random order on the same laptop with other programs running. These are medians with 20,000 stored sections:

| What | context-mode 2.2.21 | context-mode-rs |
|---|--:|--:|
| Hook before a tool call | 33 ms | 3.6 ms |
| Hook after a tool call, 64 KiB of output | 105 ms | 5.3 ms |
| Hook after a tool call, 1 MiB of output | 639 ms | 17 ms |
| 1 MiB of output until search finds it | 559 ms | 225 ms |
| One search | 51 ms | 2.4 ms |
| `ctx_execute` of `true` | 10 ms | 21 ms |
| Memory of an idle server | 141 MiB | 10 MiB |

`ctx_execute` is slower because it isolates the code, which the original does not do. See [docs/benchmarks.md](docs/benchmarks.md) for the method, full tables, and differences between the two programs.

## Limits

- **Real-model testing was small.** We ran real models only in Claude Code (Sonnet 5.5) and Codex, on short and medium tasks. We did not test multi-hour sessions.
- **Other agents had no real-model runs.** Pi ran only against a fake model server. For the other eight agents, tests replay event formats from vendor documentation ([docs/adapters.md](docs/adapters.md)).
- **Linux only.** We tested only on Linux. On macOS and Windows, `ctx_execute` runs only Morrow scripts.
- **Sandbox startup and large results.** Starting a sandboxed command takes longer than spawning a plain process. We index results over 16 KiB on first read, so a search right after a large result waits for indexing to finish.

See [docs/testing.md](docs/testing.md) for the full list of test gaps.

## Documentation

Run `mise run check` to run formatting, Clippy, all tests, and decision-record validation.

| File | Content |
|---|---|
| [docs/behavior.md](docs/behavior.md) | Required behavior and requirement IDs |
| [docs/architecture.md](docs/architecture.md) | Crate layout and design choices |
| [docs/adapters.md](docs/adapters.md), [docs/bridge.md](docs/bridge.md) | Agent hook formats and JavaScript bridge protocol |
| [docs/testing.md](docs/testing.md) | Test coverage and known gaps |
| [docs/benchmarks.md](docs/benchmarks.md) | Latency, search quality, and real-model cost benchmarks |
| [docs/provenance.md](docs/provenance.md) | Clean-room rules and sources |
| [decisions/](decisions) | Architecture and project decision records |

## License and provenance

Licensed under the [MIT License](LICENSE). We wrote this clean-room implementation from public documentation. It uses none of the code, prompts, fixtures, or tests from `mksglu/context-mode` (Elastic License 2.0). See [docs/provenance.md](docs/provenance.md) for details.
