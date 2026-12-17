# context-mode-rs

Coding agents fill their context window with long tool output. context-mode-rs stores that output in a local SQLite database and
gives the agent only the part it needs, plus an exact way to read the rest.

It is a prototype: one Rust binary, no Node.js, for eleven agents. Model-written code runs in an operating system sandbox. The
rules that route and shorten output are [Morrow](https://morrow-lang.org/) scripts, so you can record what they decided and
see which decisions change before you activate an edit.

Status: under construction. See [what it must do](docs/behavior.md), [how it is built](docs/architecture.md) and
[where it comes from](docs/provenance.md).

MIT license.
