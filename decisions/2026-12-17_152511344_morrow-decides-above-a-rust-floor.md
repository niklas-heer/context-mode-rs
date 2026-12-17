+++
schema_version = 1
id = "01MA29PY9GJKSBHRDCVR3K5ZM6"
title = "Morrow decides above a Rust floor"
date = "2026-12-17"
status = "accepted"
tags = ["policy", "security"]
+++

## Decision

Write routing, replacement, redaction and weight rules in Morrow, and enforce user deny rules, containment, sandbox limits and base redaction in Rust first.

## Why

Rules must be replayable and comparable before activation, but an edited policy must not weaken safety.

## Consequences

- Recorded decisions can be replayed and an edit's impact listed.
- The Rust floor sees the original input; the policy sees redacted facts.
- Fact extraction changes make old recordings incomparable, so they carry a version.
