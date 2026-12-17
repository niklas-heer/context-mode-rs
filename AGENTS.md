# context-mode-rs

A Rust program that keeps long tool output out of a coding agent's context window. One binary, `context-mode-rs`, serves agent hooks
and an MCP server with nine `ctx_*` tools.

- `docs/behavior.md` says what it must do. Requirement ids (`EX-3`) are stable; name them in tests. Change it together with the code.
- `docs/architecture.md` says how the parts fit. `docs/bridge.md` is the protocol for agents that load JavaScript.
- `docs/provenance.md` has the clean-room rules. The original project is under the Elastic License 2.0: never open its source and
  never copy its code, prompts, fixtures or tests.

## Boundaries

- `cm-core` holds the traits. Only `cm-cli` names concrete types. Do not add other dependencies between crates.
- Only `Gate::approve_exec` may make an `ApprovedExec`, and only a `Runner` may start model-written code.
- Adapters and JavaScript shims translate. They decide nothing.
- Redact before storing, recording or handing text to the policy.
- A hook never breaks the agent's tool call. One of our own tools never runs when its rules cannot be checked.

## Work

- `mise run check` runs format, clippy, tests and `vrdx validate`. All must pass before a commit.
- Test through the public entry point of a crate or the built binary. Tests use a temporary home and never the real one.
- `unsafe`, `unwrap`, `expect`, `panic!` and indexing are denied outside tests. Tool errors are one line that names the fix.
- Use conventional commits. Remove debug output with `mise run clean-debug` when a longer task is done.

<!-- vrdx:start -->
## Decisions

Consequential engineering decisions live in `decisions/` as vrdx records. Before a choice with lasting consequences, run `vrdx context "<question>" --json`. After the user agrees, record it with `vrdx new --from-json - --json` as described by `vrdx guide --json`. The full workflow is in `.agents/skills/vrdx/SKILL.md`.
<!-- vrdx:end -->
