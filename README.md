# context-mode-rs

> **Stopped on 2026-12-17.** This was an experiment, and it is finished. Runs with real models showed that Claude Code and Codex
> already shorten long tool output well enough. Neither this tool nor the original saved money on most tasks, and one sentence in
> `AGENTS.md` about filtering long output did about as well as either. The measurements are in
> [docs/benchmarks.md](docs/benchmarks.md#with-a-real-model). The sandbox, the shell parser, redaction and policy replay may be
> useful elsewhere.

Coding agents fill their context window, the text a model can see at once, with long tool output. context-mode-rs stores that output in a
local SQLite database. The agent gets the part it needs and an exact way to read the rest.

This is a prototype for Linux: one Rust program for eleven coding agents, without Node.js. It rebuilds the behavior of
[context-mode](https://github.com/mksglu/context-mode) from its public documentation and uses none of its code
([rules and sources](docs/provenance.md)).

## What it does

- **Shortens results.** A hook is a command that an agent starts before and after each of its tool calls. After the call, our hook stores the
  full result and hands the agent an excerpt with the calls that find or read the rest.
- **Runs code in a sandbox.** `ctx_execute` and `ctx_batch` run model-written code without network access, without your home directory, and on
  a copy of the project whose changes are dropped.
- **Searches.** `ctx_search` finds stored text by words, parts of identifiers and misspelled words, also in Chinese, Japanese and Korean.
- **Remembers the session.** After the agent compacts its context, it gets back the goal, decisions, open errors and changed files.
- **Lets you change the rules and see the effect first.** [Morrow](https://morrow-lang.org/) scripts decide what is blocked, shortened or
  redacted. Each decision is recorded. `policy impact` shows which recorded decisions your edit would change.

Agents: Claude Code, Codex, Gemini CLI, Qwen Code, Copilot CLI, VS Code, Kiro, Z Code, Pi, OMP and OpenCode.

## Try it

You need Rust 1.100 and, for the full sandbox, `bubblewrap`.

```sh
cargo build --release
install -Dm755 target/release/context-mode-rs ~/.local/bin/context-mode-rs

context-mode-rs setup --list       # which agents are on this machine
context-mode-rs setup --dry-run    # what would change, writes nothing
context-mode-rs setup              # writes the entries after you agree
context-mode-rs doctor             # checks the result
context-mode-rs setup --remove     # takes only our entries out again
```

Stored output, recordings and settings are in `~/.context-mode-rs`.

## Change the rules

```sh
context-mode-rs policy init my.mr        # the built-in rules as a file to edit
context-mode-rs policy check my.mr       # compiles it and runs its tests
context-mode-rs policy impact my.mr      # recorded decisions that would change
context-mode-rs policy activate my.mr    # use it from now on
context-mode-rs policy rollback          # back to the rules before
```

A policy cannot switch off the fixed protections: your agent's own deny rules, the limits of the sandbox, and the redaction of known kinds of
secrets. Network access and lasting writes in the sandbox also need a line in `~/.context-mode-rs/config.toml`, which a project cannot set:

```toml
[sandbox]
allow_network = true
allow_write = true
```

## Speed

Both programs ran in random order on the same laptop, with other programs running. These are medians with 20,000 stored sections:

| What | context-mode 2.2.21 | context-mode-rs |
|---|--:|--:|
| Hook before a tool call | 33 ms | 3.6 ms |
| Hook after a tool call, 64 KiB of output | 105 ms | 5.3 ms |
| Hook after a tool call, 1 MiB of output | 639 ms | 17 ms |
| 1 MiB of output until search finds it | 559 ms | 225 ms |
| One search | 51 ms | 2.4 ms |
| `ctx_execute` of `true` | 10 ms | 21 ms |
| Memory of an idle server | 141 MiB | 10 MiB |

`ctx_execute` is slower because it isolates the code, which the original does not do. [docs/benchmarks.md](docs/benchmarks.md) has the method,
all numbers and the differences between the programs.

## Limits

- **It rarely saves money with today's agents.** Neither ours nor the original did in short tasks. Both did in a long session with many
  medium outputs in Codex, but one sentence in `AGENTS.md` that tells the model to filter long output saved almost as much
  ([numbers](docs/benchmarks.md#against-the-original-and-with-codex)).
- **With Claude Code it saved no money in our test.** Claude Sonnet 5.5 did four kinds of tasks with and without it. Claude Code already saves
  long output to a file, and the model filters by itself. Reviewing long diffs cost about a quarter more
  ([numbers](docs/benchmarks.md#with-a-real-model)).
- **The other agents have not run with a real model.** Codex and Pi ran with it against a fake model server. For the other eight agents, the tests send
  events in the format that each vendor documents. [docs/adapters.md](docs/adapters.md) lists what was checked and what is assumed.
- **Only Linux is tested.** On macOS and Windows, only Morrow code can run in `ctx_execute`.
- **A run in the sandbox starts slower than a plain process.** A search right after a very large result waits until that result is indexed.

[docs/testing.md](docs/testing.md) has the full list of gaps.

## Development

`mise run check` runs the format check, the linter, all tests and the check of the decision records.

| File | Content |
|---|---|
| [docs/behavior.md](docs/behavior.md) | What the program must do |
| [docs/architecture.md](docs/architecture.md) | How it is built, and why |
| [docs/adapters.md](docs/adapters.md), [docs/bridge.md](docs/bridge.md) | Hook formats of the agents |
| [docs/testing.md](docs/testing.md) | Which test covers which requirement |
| [docs/benchmarks.md](docs/benchmarks.md) | Speed and search quality |
| [decisions/](decisions) | Decisions and their reasons |

MIT license.
