//! Black-box tests of `context-mode-rs`, grouped by golden path. `docs/testing.md` maps requirements to tests.
//!
//! The comment above each test names the requirements of `docs/behavior.md` that it checks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests: helper functions of this file are not marked #[test]"
)]

mod coverage;
mod gp01_install;
mod gp02_tools;
mod gp03_routing;
mod gp04_execution;
mod gp05_search;
mod gp06_compaction;
mod gp07_identity;
mod gp08_concurrency;
mod gp09_sandbox;
mod gp10_stats;
mod gp11_care;
mod lifecycle;
mod policy;
