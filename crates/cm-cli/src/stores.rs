//! Stores that mark themselves as in use while a server has them open (LC-5, SQ-7).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use cm_core::project::Project;
use cm_core::store::{Store, Stores};
use cm_core::{AgentId, Result};
use cm_store::{Owner, SqliteStores};

/// Registers this process as an owner of each project store before it opens it.
pub struct OwnedStores {
    inner: Arc<SqliteStores>,
    agent: AgentId,
    owners: Mutex<BTreeMap<String, Owner>>,
}

impl OwnedStores {
    pub fn new(inner: Arc<SqliteStores>, agent: AgentId) -> Self {
        Self {
            inner,
            agent,
            owners: Mutex::default(),
        }
    }

    pub fn claim(&self, project: &Project) -> Result<()> {
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        if !owners.contains_key(&project.key) {
            owners.insert(project.key.clone(), Owner::register(project, self.agent)?);
        }
        Ok(())
    }

    /// Remove the marks. Other threads may still hold the stores when the server ends.
    pub fn release(&self) {
        self.owners.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

impl Stores for OwnedStores {
    fn open(&self, project: &Project) -> Result<Arc<dyn Store>> {
        self.claim(project)?;
        self.inner.open(project)
    }
}
