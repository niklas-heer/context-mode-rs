//! Harness for black-box tests: starts the built binary with an isolated home, speaks MCP, the bridge protocol and
//! the hook protocol of each agent.
//!
//! Nothing here uses a crate of this workspace. What a test needs to know about the program comes from
//! `docs/behavior.md` and `docs/bridge.md`, and is kept in one place:
//!
//! - [`cli`]: the command lines that the specification names but does not spell out,
//! - [`agents`]: one module per agent with its native events and replies,
//! - [`policy`]: the edits that turn the built-in policy into a changed one.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::needless_pass_by_value,
    reason = "this crate is only a test harness: a broken expectation must stop the test"
)]

pub mod agent;
pub mod agents;
pub mod binary;
pub mod bridge;
pub mod cli;
pub mod doctor;
pub mod http;
pub mod installed;
pub mod mcp;
pub mod policy;
pub mod proc;
pub mod reply;
pub mod session;
pub mod text;
pub mod wire;
pub mod world;

pub use agent::{Compaction, Effect, Event, Host, Outcome, Replace, Source, Tool};
pub use mcp::Mcp;
pub use reply::Reply;
pub use session::Session;
pub use world::World;

/// Ends the test with a printed reason when the machine lacks something. Only for features of the host, never to
/// hide a failure.
#[macro_export]
macro_rules! need {
    ($condition:expr, $($reason:tt)+) => {
        if !$condition {
            eprintln!("SKIP {}:{}: {}", file!(), line!(), format_args!($($reason)+));
            return;
        }
    };
}
