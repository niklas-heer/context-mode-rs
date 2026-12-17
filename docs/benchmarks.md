# Benchmarks

This page has two checks: how fast the hooks and the MCP server are, and how well `ctx_search` finds things. Both use only the built
binary. The speed check can also measure the original project, the npm package `context-mode`, as a black box.

**Status on 2026-12-17:** only the original has numbers. `context-mode-rs` is not finished, so its side is empty.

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

## Speed of the original

`context-mode` 2.2.21 on 2026-12-17. AMD Ryzen 7 PRO 7840U, 16 threads, Linux 7.3.6, btrfs on LUKS, Node.js 26.13.1.

**These numbers were taken on a busy machine.** Other builds ran at the same time, and the load average was between 8 and 14. The empty Node.js
program took 25 ms at p50 and 51 ms at p95 here, and 19 ms and 22 ms when the machine was quiet
([architecture.md](architecture.md)). The p95 and p99 values therefore say more about the machine than about the program. They are a
first reference and not a basis for a claim. Any comparison must come from one run that measures both programs on a quiet machine.

| What | Store | Runs | p50 ms | p95 ms | p99 ms | CPU ms | Peak RSS MiB |
|---|---|--:|--:|--:|--:|--:|--:|
| `/bin/true` | none | 300 | 0.74 | 1.83 | 4.69 | 0.66 | 3.1 |
| `node -e ''` | none | 300 | 25.24 | 51.08 | 89.50 | 28.81 | 47.6 |
| before tool, allow | empty | 100 | 38.11 | 54.63 | 55.66 | 42.84 | 52.0 |
| before tool, allow | populated | 100 | 36.29 | 110.96 | 143.23 | 42.47 | 52.1 |
| before tool, allow | contended | 100 | 36.20 | 62.19 | 99.87 | 40.35 | 52.1 |
| before tool, deny | empty | 100 | 37.31 | 51.96 | 55.88 | 41.24 | 51.9 |
| before tool, deny | populated | 100 | 35.91 | 81.59 | 130.16 | 41.67 | 52.0 |
| before tool, deny | contended | 100 | 34.23 | 67.14 | 146.43 | 39.47 | 51.9 |
| after tool, 8 KiB | empty | 100 | 69.77 | 94.00 | 124.98 | 62.22 | 57.0 |
| after tool, 8 KiB | populated | 100 | 68.50 | 158.26 | 218.87 | 62.97 | 56.9 |
| after tool, 8 KiB | contended | 100 | 72.29 | 290.67 | 410.42 | 65.07 | 77.3 |
| after tool, 64 KiB | empty | 100 | 96.34 | 133.76 | 145.01 | 95.65 | 70.2 |
| after tool, 64 KiB | populated | 100 | 119.67 | 237.42 | 251.58 | 115.74 | 72.0 |
| after tool, 64 KiB | contended | 100 | 122.27 | 367.98 | 393.16 | 121.70 | 83.3 |
| after tool, 1 MiB | empty | 100 | 567.39 | 795.43 | 818.30 | 567.20 | 88.8 |
| after tool, 1 MiB | populated | 100 | 700.45 | 1140.96 | 1249.91 | 664.55 | 88.8 |
| after tool, 1 MiB | contended | 100 | 963.30 | 1138.43 | 1201.29 | 777.00 | 89.0 |
| 1 MiB result, hook returns, server runs | empty | 25 | 559.08 | 819.32 | 897.54 | 513.09 | 88.2 |
| 1 MiB result, hook returns, server runs | populated | 25 | 814.28 | 1055.05 | 1057.07 | 726.10 | 88.8 |
| 1 MiB result until search finds it | empty | 25 | 571.35 | 832.69 | 908.22 | 534.72 | 124.7 |
| 1 MiB result until search finds it | populated | 25 | 828.51 | 1150.65 | 1225.15 | 739.21 | 151.8 |
| MCP server: start to tools/list | populated | 100 | 209.25 | 380.54 | 488.95 | 282.99 | 122.1 |
| ctx_search, one query | populated | 500 | 83.46 | 169.28 | 206.63 | 72.83 | 199.8 |
| ctx_execute of `true` | populated | 100 | 11.09 | 21.89 | 25.93 | 8.54 | 130.6 |

Other observations:

- 1 MiB of output became a reply of 624 bytes, 64 KiB one of 618 bytes and 8 KiB one of 617 bytes. The sizes include the JSON around the
  text and the path of the package.
- `ctx_index` reported 20,000 chunks for the populated store.
- The background writer reached 5.8 results per second instead of ten. No write failed. A faster program writes more often in the
  contended test, which makes that test harder for it.
- The expected document was in the reply for all 414 searches that have one.
- An idle server used 0.000 % of one CPU over ten seconds, had 148 MiB resident and no child processes.

## Speed of context-mode-rs

Not measured yet. Budgets that `--check` enforces, at p95 and for the empty and the populated store:

| Requirement | Workload | Budget |
|---|---|--:|
| HK-11 | Before tool, and after tool with 8 KiB | under 10 ms |
| HK-11 | After tool with 64 KiB and 1 MiB | under 20 ms |
| SE-12 | `ctx_search` with 20,000 chunks | 30 ms or less |

HK-11 names "small events" and "a 1 MiB result". The check counts 8 KiB as small and holds 64 KiB to the limit of the 1 MiB result.

## Where the two programs do different work

Keep these in mind when both columns are filled:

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

| Held-out kind | Queries | recall@5 | MRR@10 |
|---|--:|--:|--:|
| accent | 16 | 1.000 | 1.000 |
| cjk | 19 | 0.632 | 0.632 |
| exact | 19 | 1.000 | 1.000 |
| identifier | 23 | 1.000 | 1.000 |
| inflection | 18 | 1.000 | 1.000 |
| natural | 24 | 1.000 | 1.000 |
| noise | 18 | 1.000 | 1.000 |
| typo | 17 | 1.000 | 0.931 |
| **total** | 154 | 0.955 | 0.947 |

All seven misses are Chinese, Japanese or Korean words. The other 135 queries found their document on the first page. We wrote the corpus, and
it has more short CJK words than most projects would search for, so the total is not a general quality score.
