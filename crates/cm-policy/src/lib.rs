//! The gate, the Morrow policy engine, and the tools to change a policy safely.
//!
//! [`Engine`] decides while an agent works. [`Library`] changes which policy it uses.

mod decision;
mod engine;
mod facts;
mod foreign;
mod glob;
mod library;
mod program;
mod redact;
mod rules;
mod runner;
mod shell;
mod versions;

pub use engine::{Engine, RuleSource};
pub use library::{Changed, Impact, Library};
