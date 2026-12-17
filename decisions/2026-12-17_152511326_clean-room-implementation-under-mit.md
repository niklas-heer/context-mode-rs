+++
schema_version = 1
id = "01MA29PY8YF3FM1FRHGNX95SJ0"
title = "Clean-room implementation under MIT"
date = "2026-12-17"
status = "accepted"
tags = ["license"]
+++

## Decision

Reimplement the behaviour of context-mode from its public design documents and never open its source.

## Why

The original is under the Elastic License 2.0, which limits reuse of its code.

## Consequences

- The code can use the MIT license.
- Some behaviours must be rediscovered by testing.
- Contributors follow docs/provenance.md.
