//! One adapter per agent. Adapters translate and decide nothing.

use std::sync::Arc;

use cm_core::adapter::Adapter;
use cm_core::{AgentId, Error, Result};

/// The adapter for an agent.
pub fn adapter(agent: AgentId) -> Result<Arc<dyn Adapter>> {
    Err(Error::internal(format!("the {agent} adapter is not built yet")))
}
