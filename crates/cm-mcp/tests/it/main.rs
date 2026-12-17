//! Tests through the public entry points, with the in-memory implementations of `cm_core::fakes`.
// The lint settings of the workspace only exempt test functions, and these files are all helpers and tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::needless_pass_by_value
)]

mod bridge;
mod catalog;
mod common;
#[cfg(unix)]
mod process;
mod server;
mod tools;
