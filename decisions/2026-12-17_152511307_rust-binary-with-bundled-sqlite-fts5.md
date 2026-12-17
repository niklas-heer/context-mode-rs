+++
schema_version = 1
id = "01MA29PY8B9H9ATQZYQAKZRGCZ"
title = "Rust binary with bundled SQLite FTS5"
date = "2026-12-17"
status = "accepted"
tags = ["storage", "performance"]
+++

## Decision

Build one Rust binary with bundled SQLite and FTS5 for storage and search.

## Why

Hooks run as new processes around every tool call. A Rust process that opens the store and commits takes under 2 ms, while an empty Node process takes 19 ms.

## Consequences

- No Node.js runtime is needed for hooks or the server.
- BM25, trigram search and transactions come from one tested engine.
- The binary includes a C library and takes longer to build.
