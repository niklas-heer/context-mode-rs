+++
schema_version = 1
id = "01MA29PYB8EA53VQKWVKCPCNQZ"
title = "Hand-written MCP without async runtime"
date = "2026-12-17"
status = "rejected"
tags = ["mcp"]
related_to = ["01MA31RQ9632A15E3PZ43GEZJ6"]
+++

## Decision

Implement MCP over stdio with threads and serde_json instead of an SDK with Tokio.

## Why

Nine tools over one transport need little code, byte-stable output and fast start.

## Consequences

- Smaller binary and simple cancellation.
- Protocol changes must be followed by hand.

## Status

Not adopted. The prototype was built this way, but the project stopped on 2026-12-17 before this was decided.
