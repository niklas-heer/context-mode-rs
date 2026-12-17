# Benchmarks

This page has two checks: how fast the hooks and the MCP server are, and how well `ctx_search` finds things. Both use only the built
binary. The speed check can also measure the original project, the npm package `context-mode`, as a black box.

**Summary on 2026-12-17:** our hook takes 4 to 17 ms where the original takes 31 to 640 ms, and a search takes 2.4 ms instead of 51 ms.
Starting code in `ctx_execute` is slower, 21 ms instead of 10 ms, because ours isolates it.

## How to run

```sh
mise run bench                          # our release binary
mise run bench -- --check               # exit 1 when a budget of HK-11 or SE-12 is missed
mise run bench -- --json > bench.json   # JSON on stdout, table on stderr

npm install --prefix /tmp/cm-npm --ignore-scripts context-mode@2.2.21
mise run bench -- --npm /tmp/cm-npm     # both programs

cargo test -p tests-e2e --test search_quality -- --nocapture   # search quality with its table
```

`--runs`, `--queries` and `--sections` make a run shorter. With the original, the full run takes about ten minutes.
`--fake` replaces our binary with a trivial stand-in that tests the benchmark itself. Its times mean nothing.

## Method

- Both programs get the same bytes: Claude Code hook events, MCP calls, project directory and environment variables. Each has its
  own temporary home. No real agent configuration is read or written.
- The original runs with the command that its own `context-mode setup --print <agent> --json` prints:
  `node <package>/hook.mjs --agent <id>` and `node <package>/server.mjs --agent <id>`. Node.js is started directly and not through a
  version manager.
- Each round runs every workload once on each program, in a new random order. Warm-up rounds run first and do not count
  (10 for 100 measured rounds).
- Each event has its own text, so nothing can be answered from an earlier run.
- For the empty and the populated store, every run starts from an exact copy of the same store. The copy is on disk and in memory
  before the clock starts. After the store was built, its server ended and three small hook events ran, as in normal use.
- Replies are checked and not only exit codes. "Allow" must not deny. "Deny" must deny. "After tool" must replace the result with at
  most half its size and name `ctx_search`. Before the run, the stored text of each size is searched and must be found. A run that
  fails the check is listed and its time does not count.
- p50, p95 and p99 are nearest-rank percentiles. With 100 runs, p99 is the second slowest run, so read it with care.

## What each number includes

| Row | Included |
|---|---|
| `/bin/true` | Cost of starting and reaping a process. Nothing can be faster |
| `node -e ''` | The same with an empty Node.js program |
| Before tool, after tool | From process start until the process has ended: reading the event from a pipe, the decision, storing, the reply. No MCP server runs, except in the contended store |
| 1 MiB result, hook returns, server runs | The same hook while an idle MCP server has the store open |
| 1 MiB result until search finds it | From the start of that hook until `ctx_search` on the running server returns the stored line. It includes the hook, any indexing that was left for later, and the search. The text can be used only after this time |
| MCP server: start to tools/list | Process start, `initialize` and `tools/list`, until the second reply has arrived |
| `ctx_search` | One call with one query, from request to reply, on a warm server |
| `ctx_execute` of `true` | One call, from request to reply, including the isolation that the program uses |

| Store | Content |
|---|---|
| empty | Schema exists, nothing is stored |
| populated | 20,000 Markdown sections of about 1 KB, indexed through `ctx_index`, one chunk each |
| contended | Starts as populated. An MCP server has it open, and another process stores 8 KiB results through the same program, up to ten per second. It grows during the test |

CPU is the mean of user plus system time. For a hook it covers the process and the children it waited for. For the server it is the CPU
time that the server used during the call. For the search-after-hook row it is the sum of both. Peak RSS is the largest value of all runs.
It cannot be lower than the `/bin/true` row, because Linux counts the memory of the starting process too.

The 500 queries are half title words, and otherwise identifiers, misspelled words and frequent words. Their text is synthetic: a vocabulary of
4,000 made-up words in which a few are frequent.

Memory and CPU are read from Linux interfaces. On other systems parts of these columns are missing.

## Results

One run on 2026-12-17 measured both programs, in random order: `context-mode` 2.2.21 and our release build. AMD Ryzen 7 PRO 7840U, 16 threads,
Linux 7.3.6, btrfs on LUKS, Node.js 26.13.1.

**The machine was not quiet.** A virtual machine and desktop programs used two to three cores the whole time, and the load average was between 5 and 10. Both
programs had the same conditions, so the comparison holds. The exact times, above all p95, would be lower on a quiet machine. For scale: starting
`/bin/true` took 0.7 ms at p50 and 0.8 ms at p95, and the empty Node.js program 22.8 ms and 25.5 ms.

| What | Store | Runs | Original p50 / p95 ms | Ours p50 / p95 ms | Original CPU ms | Ours CPU ms | Original RSS MiB | Ours RSS MiB |
|---|---|--:|--:|--:|--:|--:|--:|--:|
| before tool, allow | empty | 100 | 32.8 / 37.0 | 3.7 / 4.2 | 35.2 | 3.6 | 52 | 10 |
| before tool, allow | populated | 100 | 32.6 / 36.4 | 3.6 / 4.0 | 35.1 | 3.5 | 52 | 10 |
| before tool, allow | contended | 100 | 34.1 / 38.3 | 3.1 / 4.9 | 35.9 | 3.0 | 52 | 10 |
| before tool, deny | empty | 100 | 32.3 / 36.1 | 3.6 / 4.0 | 34.3 | 3.5 | 52 | 10 |
| before tool, deny | populated | 100 | 31.3 / 34.8 | 3.6 / 4.0 | 33.3 | 3.5 | 52 | 10 |
| before tool, deny | contended | 100 | 32.4 / 36.7 | 3.2 / 3.9 | 34.2 | 3.0 | 52 | 10 |
| after tool, 8 KiB | empty | 100 | 63.9 / 67.9 | 5.9 / 6.7 | 51.3 | 5.7 | 57 | 11 |
| after tool, 8 KiB | populated | 100 | 66.6 / 71.0 | 6.1 / 6.6 | 53.4 | 6.0 | 57 | 11 |
| after tool, 8 KiB | contended | 100 | 59.7 / 98.7 | 6.1 / 19.8 | 54.8 | 7.3 | 58 | 13 |
| after tool, 64 KiB | empty | 100 | 83.9 / 89.8 | 5.3 / 5.7 | 76.1 | 5.1 | 70 | 11 |
| after tool, 64 KiB | populated | 100 | 105 / 131 | 5.3 / 5.9 | 94.2 | 5.3 | 72 | 11 |
| after tool, 64 KiB | contended | 100 | 112 / 159 | 5.2 / 6.6 | 103 | 5.3 | 72 | 11 |
| after tool, 1 MiB | empty | 100 | 502 / 520 | 16.9 / 19.2 | 441 | 20.4 | 89 | 20 |
| after tool, 1 MiB | populated | 100 | 639 / 673 | 16.9 / 17.8 | 570 | 20.3 | 89 | 20 |
| after tool, 1 MiB | contended | 100 | 874 / 1030 | 17.9 / 64.6 | 736 | 23.0 | 89 | 20 |
| 1 MiB result, hook returns, server runs | empty | 25 | 490 / 519 | 16.4 / 17.3 | 434 | 19.9 | 89 | 20 |
| 1 MiB result, hook returns, server runs | populated | 25 | 551 / 572 | 16.8 / 18.1 | 564 | 20.2 | 89 | 20 |
| 1 MiB result until search finds it | empty | 25 | 499 / 528 | 107 / 114 | 452 | 100 | 124 | 20 |
| 1 MiB result until search finds it | populated | 25 | 559 / 585 | 225 / 233 | 573 | 215 | 142 | 20 |
| MCP server: start to tools/list | populated | 100 | 170 / 195 | 2.4 / 2.7 | 215 | 2.3 | 121 | 7 |
| ctx_search, one query | populated | 500 | 51.0 / 85.2 | 2.4 / 4.7 | 42.8 | 2.6 | 241 | 13 |
| ctx_execute of `true` | populated | 100 | 9.9 / 10.9 | 21.1 / 26.0 | 7.3 | 5.0 | 131 | 12 |

Other observations:

- The agent gets 675 to 698 bytes instead of 8 KiB to 1 MiB of output. With the original it gets 469 to 476 bytes.
- Both programs had the expected document in the reply for all 414 searches that have one, and both reported 20,000 chunks for the populated store.
- The background writer of the contended store reached 10.0 results per second with ours and 7.2 with the original. The target is ten. So our
  contended rows ran under more load. No write failed.
- An idle server had 10.1 MiB resident with ours and 141.4 MiB with the original. Neither used measurable CPU time in ten seconds.
- The CPU time of a server is known in steps of 10 ms, so it is a mean over many calls and rough in rows with 25 runs.

## Budgets

`--check` enforces these limits at p95, for the empty and the populated store. The run above meets all of them.

| Requirement | Workload | Budget |
|---|---|--:|
| HK-11 | Before tool, and after tool with 8 KiB | under 10 ms |
| HK-11 | After tool with 64 KiB and 1 MiB | under 20 ms |
| SE-12 | `ctx_search` with 20,000 chunks | 30 ms or less |

HK-11 names "small events" and "a 1 MiB result". The check counts 8 KiB as small and holds 64 KiB to the limit of the 1 MiB result.

## Where the two programs do different work

Keep these in mind when you compare the columns:

- **Isolation.** In our probe, code in the original's `ctx_execute` could read a file in the home directory, and a file that it wrote in the
  project stayed there. Its documentation describes a local subprocess in the project folder. Our specification asks for an OS sandbox
  and drops such changes (SB-1, SB-2). So our `ctx_execute` time pays for work that the original does not do.
- **Indexing.** We store a result over 16 KiB first and index it when somebody reads it. The time until the hook returns is then not the whole
  cost, so it must always be shown next to the time until search finds the text. For the original, the two times differ by
  less than 20 ms at p50, so its hook appears to finish nearly all of that work before it returns.
- **Policy.** We run a policy program for each event and record its decision (PO-5).
- **Runtime.** A large part of the original's small events is the start of Node.js. The original also works on macOS and Windows with the same
  files. This benchmark says nothing about those systems.
- **Agents that load JavaScript** (Pi, OMP, OpenCode) keep the original's plugin in their own process and do not start a hook process for each
  event. The hook rows do not apply there.

## Search quality

Corpus, query kinds, labels and metrics are described in [tests-e2e/search/README.md](../tests-e2e/search/README.md). Our floors on the held-out
queries are recall@5 ≥ 0.96 and MRR@10 ≥ 0.80.

To check the test itself against a real server, it also ran once on the original (`SEARCH_QUALITY_SERVER`, 2026-12-17). The labels were
fixed before that run and did not change after it.

| Held-out kind | Queries | Original recall@5 | Original MRR@10 | Ours recall@5 | Ours MRR@10 |
|---|--:|--:|--:|--:|--:|
| accent | 16 | 1.000 | 1.000 | 1.000 | 1.000 |
| cjk | 19 | 0.632 | 0.632 | 1.000 | 1.000 |
| exact | 19 | 1.000 | 1.000 | 1.000 | 1.000 |
| identifier | 23 | 1.000 | 1.000 | 1.000 | 1.000 |
| inflection | 18 | 1.000 | 1.000 | 1.000 | 1.000 |
| natural | 24 | 1.000 | 1.000 | 1.000 | 1.000 |
| noise | 18 | 1.000 | 1.000 | 1.000 | 1.000 |
| typo | 17 | 1.000 | 0.931 | 1.000 | 1.000 |
| **total** | 154 | 0.955 | 0.947 | 1.000 | 1.000 |

All seven misses of the original are Chinese, Japanese or Korean words. A perfect score mostly says that this test is easy: 80 short documents
and 60 logs, all written by us. It catches a search that gets worse. It does not show how good search is in a large real project.

## With a real model

On 2026-12-17, Claude Code 2.1.351 with Claude Sonnet 5.5 did the same tasks with and without our hooks and server. Every answer
named the right causes, files or notes, and every review covered all eight commits. These are means. Cost is the list price that Claude Code reports.

| Task | Runs each | Steps without | Steps with | Cost without | Cost with | Largest context without | Largest context with |
|---|--:|--:|--:|--:|--:|--:|--:|
| Find three failures in a log of 470 KB | 3 | 4.0 | 4.0 | $0.052 | $0.053 | 24,600 | 22,700 |
| Explain a mechanism from the code | 3 | 6.3 | 9.7 | $0.107 | $0.108 | 33,400 | 33,700 |
| Review the diffs of eight commits | 3 | 5.0 | 12.3 | $0.137 | $0.174 | 41,700 | 47,700 |
| Answer a question from 170 Markdown notes | 8 | 3.6 | 4.3 | $0.047 | $0.049 | 21,700 | 22,200 |

- The model filtered large output itself with `grep` and `tail`, so little was left to save.
- For a review the model needs the whole text. It then fetched in parts what we had shortened.
- With 170 indexed notes and an instruction to use `ctx_search` first, the model still used its own Grep in all eight runs.
- After a compaction, both variants still knew the decisions and found a line of a command that could run only once. Claude Code keeps long
  output in a file of the session.
- An excerpt of 256 B, ranked by the words of the command, hid the only warning in 300 lines. Since then, HK-6b applies. Only the review was
  measured again after that change.

A few runs of one model on small tasks show no more than a direction. Long sessions over hours were not tested.

### Against the original, and with Codex

The same day, the original (context-mode 2.2.21) ran as a black box beside ours, in Claude Code (Sonnet 5.5) and in Codex 0.178.0 with its
default model. A fifth task asks the model to read eleven outputs of up to 15 KB in one session, one per crate. Two runs per cell, six for
the Codex deploy task. Every answer was right except where the deploy table says otherwise.

Claude Code, cost in dollars at list price:

| Task | Without | Ours | Original |
|---|--:|--:|--:|
| Failures in a log | 0.055 | 0.055 | 0.046 |
| Mechanism from the code | 0.108 | 0.136 | 0.136 |
| Diffs of eight commits | 0.168 | 0.273 | 0.142 |
| One-time deploy | 0.027 | 0.022 | 0.033 |
| Eleven outputs in one session | 0.270 | 0.215 | 0.288 |

Codex, in price units where fresh input counts 1, cached input 0.1 and output 8 (an assumed ratio; Codex does not report a price). "Note" is
one sentence in `AGENTS.md`: without a tool, filter long output with grep, tail or a script; with ours, run it through `ctx_execute`.

| Task | Without | Without, with note | Ours | Ours, with note | Original |
|---|--:|--:|--:|--:|--:|
| Failures in a log | 14.9k | 14.5k | 25.9k | 29.7k | 26.9k |
| One-time deploy | 13.8k | 12.9k | 21.2k | 27.5k | 28.4k |
| Mechanism from the code | 52.7k | | 59.9k | | 57.7k |
| Diffs of eight commits | 57.1k | 46.7k | 60.6k | 73.7k | 66.8k |
| Eleven outputs in one session | 67.6k | 39.0k | 63.1k | 34.8k | 29.9k |

| Codex deploy: the one warning reported | Without | Without, with note | Ours | Ours, with note | Original |
|---|--:|--:|--:|--:|--:|
| Runs | 3 of 6 | 4 of 4 | 5 of 6 | 4 of 4 | 5 of 6 |

- Codex cuts the middle out of a long output. Plain Codex then missed the warning in half the runs. One sentence that tells the model to
  filter long output fixed that without any tool.
- On short tasks, either tool costs Codex 50 to 100 % more: its instructions and tool list are about 10,000 tokens that are not cached.
- In the session with eleven outputs, the original saved the most (56 %). It made the model process each output with a short program and
  read only the result. Its answers named the same changes as those of plain Codex. Ours saved as much only with the note, because it cannot
  replace output in Codex and its own instructions do not ask for `ctx_execute`.
- Our Codex entries leave the tools deferred. The original's entries keep them loaded (`omit_tools_from = ["deferred"]`). For these runs
  ours had that line added by hand.
- In Claude Code neither tool saved much. Claude Code keeps output over 30 KB in a file, and the model filters by itself.

