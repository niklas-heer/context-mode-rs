# Benchmarks

This page has two checks: how fast the hooks and the MCP server are, and how well `ctx_search` finds things. Both use only the built
binary. The speed check can also measure the original project, the npm package `context-mode`, as a black box.

**Summary on 2026-12-17:** our hook takes 3 to 17 ms where the original takes 32 to 650 ms, and a search takes 2.5 ms instead of 48 ms.
Starting code in `ctx_execute` is slower, 18 ms instead of 8 ms, because ours isolates it.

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

**The machine was not quiet.** A virtual machine and desktop programs used two to three cores the whole time, and the load average was between 5 and 7. Both
programs had the same conditions, so the comparison holds. The exact times, above all p95, would be lower on a quiet machine. For scale: starting
`/bin/true` took 0.7 ms at p50 and 0.9 ms at p95, and the empty Node.js program 23.4 ms and 33.6 ms.

| What | Store | Runs | Original p50 / p95 ms | Ours p50 / p95 ms | Original CPU ms | Ours CPU ms | Original RSS MiB | Ours RSS MiB |
|---|---|--:|--:|--:|--:|--:|--:|--:|
| before tool, allow | empty | 100 | 32.7 / 36.5 | 3.4 / 3.7 | 35.0 | 3.2 | 52 | 10 |
| before tool, allow | populated | 100 | 33.2 / 38.4 | 3.4 / 4.0 | 35.3 | 3.3 | 52 | 10 |
| before tool, allow | contended | 100 | 34.6 / 62.7 | 3.2 / 5.4 | 39.7 | 3.2 | 52 | 10 |
| before tool, deny | empty | 100 | 31.7 / 35.7 | 3.4 / 3.8 | 33.9 | 3.3 | 52 | 10 |
| before tool, deny | populated | 100 | 32.4 / 38.1 | 3.4 / 4.4 | 34.8 | 3.3 | 52 | 10 |
| before tool, deny | contended | 100 | 34.2 / 60.7 | 3.2 / 5.2 | 39.3 | 3.2 | 52 | 10 |
| after tool, 8 KiB | empty | 100 | 63.9 / 68.2 | 5.4 / 6.0 | 51.2 | 5.3 | 57 | 11 |
| after tool, 8 KiB | populated | 100 | 68.5 / 77.2 | 6.0 / 7.2 | 55.0 | 5.9 | 57 | 11 |
| after tool, 8 KiB | contended | 100 | 65.3 / 240 | 6.5 / 36.4 | 75.0 | 8.8 | 88 | 13 |
| after tool, 64 KiB | empty | 100 | 83.8 / 89.8 | 5.0 / 5.4 | 75.4 | 4.8 | 70 | 11 |
| after tool, 64 KiB | populated | 100 | 110 / 137 | 5.1 / 6.1 | 96.9 | 5.1 | 72 | 11 |
| after tool, 64 KiB | contended | 100 | 120 / 299 | 5.2 / 12.6 | 123 | 6.1 | 76 | 12 |
| after tool, 1 MiB | empty | 100 | 501 / 536 | 16.3 / 17.7 | 441 | 19.7 | 89 | 20 |
| after tool, 1 MiB | populated | 100 | 651 / 728 | 16.6 / 19.6 | 589 | 20.3 | 89 | 20 |
| after tool, 1 MiB | contended | 100 | 934 / 1125 | 18.6 / 57.4 | 780 | 24.7 | 89 | 20 |
| 1 MiB result, hook returns, server runs | empty | 25 | 493 / 563 | 16.4 / 19.4 | 446 | 19.7 | 89 | 20 |
| 1 MiB result, hook returns, server runs | populated | 25 | 552 / 615 | 16.4 / 18.5 | 560 | 20.1 | 88 | 20 |
| 1 MiB result until search finds it | empty | 25 | 502 / 573 | 108 / 124 | 469 | 19.8 | 126 | 20 |
| 1 MiB result until search finds it | populated | 25 | 561 / 626 | 220 / 231 | 568 | 20.1 | 142 | 20 |
| MCP server: start to tools/list | populated | 100 | 170 / 193 | 2.4 / 2.7 | 217 | 2.2 | 122 | 7 |
| ctx_search, one query | populated | 500 | 48.5 / 83.5 | 2.5 / 4.9 | 42.4 | 0.1 | 241 | 13 |
| ctx_execute of `true` | populated | 100 | 7.7 / 8.2 | 18.0 / 20.6 | 7.3 | 4.2 | 131 | 12 |

Other observations:

- The agent gets 675 to 698 bytes instead of 8 KiB to 1 MiB of output. With the original it gets 469 to 476 bytes.
- Both programs had the expected document in the reply for all 414 searches that have one, and both reported 20,000 chunks for the populated store.
- The background writer of the contended store reached 10.0 results per second with ours and 5.9 with the original. The target is ten. So our
  contended rows ran under more load. No write failed.
- An idle server had 9.9 MiB resident with ours and 141.0 MiB with the original. Neither used measurable CPU time in ten seconds.
- The CPU time of a server is known in steps of 10 ms, so it is a mean over many calls and rough in rows with 25 runs.
- 1 run(s) of the original failed the check and do not count: 1 MiB result until search finds it, not found within 30 s.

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
