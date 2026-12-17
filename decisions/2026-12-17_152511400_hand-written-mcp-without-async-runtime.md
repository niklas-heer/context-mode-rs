+++
schema_version = 1
id = "01MA29PYB8EA53VQKWVKCPCNQZ"
title = "Hand-written MCP without async runtime"
date = "2026-12-17"
status = "proposed"
tags = ["mcp"]
+++

## Decision

Implement MCP over stdio with threads and serde_json instead of an SDK with Tokio.

## Why

Nine tools over one transport need little code, byte-stable output and fast start.

## Consequences

- Smaller binary and simple cancellation.
- Protocol changes must be followed by hand.
