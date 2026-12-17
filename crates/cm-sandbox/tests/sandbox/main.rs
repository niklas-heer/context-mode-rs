//! Real runs in real sandboxes. Nothing here contacts another host.
//!
//! A test for a tier that this machine lacks prints `SKIPPED` with the reason, or fails when
//! `SANDBOX_TESTS_REQUIRE_ALL` is set.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, reason = "helpers of tests fail like tests")]

mod isolation;
mod languages;
mod lifecycle;
mod measure;
mod script;
mod world;
mod write;
