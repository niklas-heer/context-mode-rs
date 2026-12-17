+++
schema_version = 1
id = "01MA29PYA338TNB411B4M4J2AV"
title = "No daemon, index large output lazily"
date = "2026-12-17"
status = "rejected"
tags = ["performance", "storage"]
related_to = ["01MA31RQ9632A15E3PZ43GEZJ6"]
+++

## Decision

Run hooks as short processes without a daemon. Store large output at once and index it at the first read.

## Why

A complete hook for a small event takes 3.4 ms as a cold process. Indexing 1 MiB takes 90 to 200 ms, which no tool call should wait for.

## Consequences

- No sockets, stale processes or version mismatches.
- No content is lost if a process ends early.
- The first search after large output is slower.

## Status

Not adopted. The prototype was built this way, but the project stopped on 2026-12-17 before this was decided.
