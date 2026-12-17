+++
schema_version = 1
id = "01MA29PYAN3G2Q9KVRTXKJ69ZR"
title = "Sandbox drops worktree changes by default"
date = "2026-12-17"
status = "proposed"
tags = ["sandbox", "security"]
+++

## Decision

Run code without network and on a private overlay of the worktree whose changes are dropped. Network and lasting writes need the user's config.

## Why

A run without side effects is safe to approve automatically, and analysis rarely needs to write.

## Consequences

- Model-written code cannot plant files that the host later executes.
- Builds in the sandbox do not keep their output unless writes are allowed.
- Linux needs bubblewrap for the full tier; Landlock gives a read-only fallback.
