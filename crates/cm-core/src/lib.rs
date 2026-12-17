//! Shared contracts of context-mode-rs.
//!
//! Every other crate depends on this one and on as little else as possible. The traits here are the
//! seams between the parts: [`store::Store`], [`policy::Gate`], [`policy::PolicyEngine`], [`exec::Runner`],
//! [`fetch::Fetcher`], [`adapter::Adapter`] and [`ops::Ops`]. Only the binary names concrete types;
//! everything else receives [`services::Services`].

pub mod adapter;
pub mod agent;
pub mod config;
pub mod consts;
pub mod context;
pub mod error;
pub mod event;
pub mod exec;
#[cfg(feature = "fakes")]
pub mod fakes;
pub mod fetch;
pub mod files;
pub mod ops;
pub mod policy;
pub mod project;
pub mod services;
pub mod store;
pub mod text;

pub use agent::AgentId;
pub use context::{CancelToken, RequestCtx, SessionId};
pub use error::{Error, Result};
