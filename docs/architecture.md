# Architecture

Status: accepted 2026-12-17 after a design review. Requirement ids refer to [behavior.md](behavior.md).

## Measurements this design rests on

Measured 2026-12-17 on the reference machine (16 threads, Linux 7.3, btrfs/LUKS, Node 26.13).

| What | p50 | p95 |
|---|---|---|
| Spawn `/bin/true` | 0.5 ms | 0.8 ms |
| Rust process: compile a small Morrow policy, open WAL SQLite, create FTS5 tables if missing, commit one row | 1.5 ms | 1.8 ms |
| Same process without the database | 1.1 ms | 1.4 ms |
| `node -e ''` (nothing else) | 19.0 ms | 21.9 ms |
| `bwrap --unshare-all … /bin/true` | 3.6 ms | 4.6 ms |
| `systemd-run --user --scope … /bin/true` | 4.8 ms | 7.4 ms |

The finished store, from opening the file to the commit: 16 KiB stored and indexed 3.7 ms p50 and 9.5 ms p95, 1 MiB stored without
an index 7.3 ms and 9.5 ms. Indexing 1 MiB takes 90 ms in an empty store and 200 ms with 20,000 sections, most of it for trigrams.
[benchmarks.md](benchmarks.md) has the numbers of the whole program.

## Decisions

1. **One binary, no daemon.** A cold process with policy and commit is under 2 ms in the probe, and a finished small hook takes
   3.4 ms. A daemon would add a socket, stale-process handling and upgrade problems to save 1 to 2 ms.
2. **Store now, index on first read.** Hooks always write the full text. Payloads up to 16 KiB are indexed in the
   same transaction. Larger ones are marked `pending`. The first reader indexes them before it searches, and an MCP
   server indexes pending sources after it has sent a reply. No background process, no lost content.
3. **Contentless FTS5 over one stored text.** `blob_text` holds the text once. Chunks are byte ranges into it. Two
   contentless FTS5 tables (`contentless_delete=1`) index the chunk: `porter unicode61 remove_diacritics 2` with title and
   body, and `trigram`. Snippets are built in Rust. The ordered read is the text itself, so it is exact.
4. **Hand-written MCP over stdio, threads, no async runtime.** Nine tools, two protocol generations, cancellation and
   byte-stable output are a few hundred lines. An SDK plus Tokio adds size and start-up for features we do not use.
5. **Morrow decides, Rust extracts facts and enforces a floor.** The shell parser is Rust. It gives the policy structured
   facts, not raw text to match. User deny rules, containment, mounts and caps stay in Rust (PO-2).
6. **Sandbox through a re-executed helper.** `bwrap` sets up namespaces, then runs our own binary as
   `__sandbox-init`, which applies rlimits, Landlock and seccomp through safe crates and then executes the interpreter. No
   `unsafe`, no `pre_exec`. Without bubblewrap the same helper gives the `landlock` tier.
   Memory and process limits use a transient cgroup scope when systemd offers one, and rlimits otherwise.
   A run of `true` takes 18 to 28 ms. Most of it is the scope: the kernel waits for a grace period of its RCU locks when a
   process moves into another cgroup, 7 to 17 ms. Bubblewrap takes 6 ms and our helper 3 ms. The overlay that catches changes lies on the disk of
   the data directory, and the kernel syncs that file system when a run ends. While other programs write gigabytes, a run took
   60 to 200 ms. Memory instead of the disk would avoid this, but a large build would then use up the memory limit of the run.
7. **Shims are dumb.** Pi, OMP and OpenCode load JavaScript in process. The shim forwards events and tool calls to one
   `context-mode-rs bridge` child as JSON lines. All decisions stay in the binary.

## Crates

```
crates/
  cm-core      types, constants, traits, project identity, paths, text helpers. No I/O beyond path resolution
  cm-store     SQLite schema and migrations, chunking, search, journal rows, retention, stats queries
  cm-policy    shell parser and facts, user deny rules, Morrow engine, default policy, recorder, replay and impact
  cm-sandbox   tiers, mount plan, limits, init helper, runner, in-process Morrow execution
  cm-fetch     HTTP with proxy support and address checks, HTML to Markdown
  cm-session   compaction state, recall, decisions, stats report
  cm-adapters  agent table, decode/encode, the agent's own rules and paths
  cm-setup     config editing, setup and removal, JS shims, doctor checks per agent
  cm-mcp       JSON-RPC server, nine tools, bridge protocol
  cm-hook      hook pipeline: decode → redact → policy → store → encode
  cm-cli       binary `context-mode-rs`: hook, mcp, bridge, setup, doctor, upgrade, policy, stats, purge
tests-e2e      black-box tests against the built binary (no dependency on the crates), fake hosts, benchmarks
```

Dependency direction: `cm-core` ← everything. `cm-mcp` and `cm-hook` use the traits plus the pure functions of `cm-session` (and
`cm-fetch::html_to_markdown`). `cm-setup` uses `cm-adapters`. Nothing else crosses.

## Contracts

The traits live in `cm-core`: `Store` and `Stores`, `Gate` and `PolicyEngine`, `Runner`, `Fetcher`, `Adapter`, `Ops`. `Services` holds
one of each. Only `cm-cli` names concrete types. `cm-core/fakes` has in-memory versions for tests.

Rules that the types express:

- A `RequestCtx` (agent, project, session, call, deadline, cancellation, time) goes into every operation. It is built from the
  host's data and never from model input.
- `Runner::run` takes an `ApprovedExec`, and only `Gate::approve_exec` makes one. So `ctx_execute`, each `ctx_batch` command,
  background jobs and the shell wrapper pass the same check.
- Order: mandatory rules on the original input, redaction, policy on redacted facts, store.
- `Store::commit` takes everything that one event or call writes and commits it in one transaction.
- `HookEffects` is a verdict plus optional text for the model. The adapter lowers what its agent cannot express: `Ask` becomes
  `Deny`, `Replace` becomes `Continue`.

## Storage

`blobs` hold immutable text once per content hash, with a `pending` flag. The `vocabulary` table lists whole words for
typo correction, because the Porter index only knows stems. Pending text is indexed in transactions of at most 1 MiB, and texts over
8 MiB get no trigram index. `sources` are occurrences of a blob with label, session,
worktree, agent and an immutable handle. Chunks are byte ranges of a blob. Search joins chunk, blob and a source in scope. A purge
deletes sources first and then blobs without a source, with their chunks and index rows.

## Policy in Morrow

```morrow
pub extern fn file_size(path: String) -> Option<Int>

pub fn pre_tool(f: PreFacts) -> PreDecision uses [file_size] { … }
pub fn post_tool(f: PostFacts) -> PostDecision { … }
pub pure fn redactions() -> List<RedactionRule> { … }   // extra patterns, run by Rust's linear-time regex engine
pub pure fn sandbox(r: SandboxRequest) -> SandboxGrant { … }
pub pure fn weights() -> Weights { … }
```

Facts that are cheap to know (is the host allowed, was this output fetched back before) are fields and not host calls, because impact
analysis cannot continue past a host call that the recording does not have.

A Morrow `expect` contract owned by the host states these signatures and the most that each may use. A policy that asks for more does
not activate.

Files: `policy/active` (content hash), `policy/versions/<sha256>.mr` and compiled `.mrb`. Recordings are Morrow transcripts in a
size-limited table in the project store. `impact` runs the recorded input on the changed policy and
compares the decisions after the Rust floor, so it shows what the agent would see. Host calls are answered from the recording, and one
that was not recorded makes the result inconclusive. Replay covers decisions on recorded inputs. If the Rust fact extractor changes, old recordings keep their old facts, and the
recording stores the extractor version so the report can say so.

## Sandbox threat model

Protects from code that the model writes or that a repository contains: the user's files, the worktree (changes go to an overlay
and are dropped), credentials, our own store, other processes, the network and the agent's configuration.

With `write: true` the code can change the worktree. A program outside the sandbox that later executes a changed file runs that
code with the user's rights. The reply names such files, but the risk remains, so write access needs the user's config.
With `network: true` the host network is shared, so loopback services are reachable.

Not covered: kernel bugs, and prompt injection through output.

## Settled in the design review

| Question | Answer |
|---|---|
| Network by default | Off. The user's config can allow requests |
| Writes by default | Dropped. The user's config can allow requests |
| Lazy index without a background process | Yes, in transactions of at most 1 MiB that can be repeated |
| Recordings by default | On, 2,000 runs or 16 MiB, redacted |
| Mandatory rules | In Rust, on the original input. The policy can only be stricter |
