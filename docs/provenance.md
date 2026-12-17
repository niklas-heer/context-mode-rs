# Provenance and clean-room rules

`mksglu/context-mode` is licensed under the Elastic License 2.0. This project is an independent
implementation under the MIT license. It reimplements behaviour, not code.

What was read: the public design documents (`docs/architecture/PRD*.md`, `TECH-SPEC.md`,
`adr/*`), the install guides, and the end-to-end cases (`e2e/cases`, `e2e/checks`) at commit
`a8e3eb4361268077faa012fc8a9ccd7dd789f2d9`. They were read from a clone outside this repository.

What was not read: `src/`, `hooks/`, `build/`, `plugins/`, `scripts/`, `tests/`, and
`docs/architecture/modules/`, which contains signatures and pseudocode.

Rules for contributors and agents:

1. Work from `docs/behavior.md`. Use the upstream design documents only to settle a question about behaviour.
2. Never open upstream source. Never copy upstream code, prompts, fixtures, test bodies or prose.
3. Write fixtures from the agent's own public documentation or from your own recorded sessions.
4. Benchmarks may run the published `context-mode` npm package as a black box.

The end-to-end cases are read only to list the behaviours that our own suite must cover. Test code is written from
`docs/behavior.md`.
