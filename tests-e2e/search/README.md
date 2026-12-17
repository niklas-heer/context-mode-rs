# Search quality check

`tests-e2e/tests/search_quality.rs` indexes these documents through the MCP tool `ctx_index` and asks the queries through `ctx_search`.

- `corpus/`: 80 documents written for this project. Build logs, test output, stack traces, API docs, JSON, source code, config,
  git logs and notes, in English, German, Russian, Japanese, Chinese, Korean, French, Spanish and Portuguese. Names, hosts and
  people are invented.
- `dev.tsv`: 66 queries for tuning. The test lists each one whose first hit is wrong.
- `heldout.tsv`: 154 queries that decide. **Do not tune against them.** The test prints only the totals per kind.

The test adds 60 generated logs that answer no query, and indexes everything in a fixed random order.

## Columns

Kind, query and the numbers of the documents that answer it, separated by tabs.

| Kind | What it tests |
|---|---|
| `natural` | A few words that a person would type |
| `exact` | A copied error message or line |
| `identifier` | A name, a path or a part of one |
| `typo` | One wrong word, within the edit distance of SE-3 |
| `inflection` | Other word forms than in the document (`retrying`, `retries`) |
| `accent` | Accents left out, or added |
| `cjk` | Chinese, Japanese and Korean words, most of them two characters long |
| `noise` | A whole question with words that do not matter |

## Labels

The labels come from how the documents were written. No search engine was asked. The test `labels_match_the_documents` checks them with
plain string comparison: an `exact`, `identifier` or `cjk` query stands in its own document and in no other, and a `typo`, `inflection`
or `accent` query stands in none.

## Metrics

A reply has five hits. Hits are told apart by source label, and two hits in one document count once, at the first position.

- recall@5: share of the expected documents on the first page. Floor on the held-out set: 0.96.
- MRR@10: mean of 1 / position of the first expected document on the first two pages, else 0. Floor: 0.80.
