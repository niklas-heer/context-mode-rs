//! The project store on SQLite. Implements [`cm_core::store::Store`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cm_core::config::PolicyConfig;
use cm_core::project::Project;
use cm_core::store::{Store, Stores};
use cm_core::{AgentId, Error, Result};

/// Opens `<home>/projects/<key>/context.db` and keeps it open.
pub struct SqliteStores {
    _limits: PolicyConfig,
}

impl SqliteStores {
    /// `limits` bounds the recordings that are kept.
    pub fn new(limits: PolicyConfig) -> Self {
        Self { _limits: limits }
    }
}

impl Stores for SqliteStores {
    fn open(&self, _project: &Project) -> Result<Arc<dyn Store>> {
        Err(Error::internal("the store is not built yet"))
    }
}

/// Marks a store as in use by this process (LC-5). Dropping it removes the mark.
pub struct Owner {
    _path: PathBuf,
}

impl Owner {
    pub fn register(_project: &Project, _agent: AgentId) -> Result<Self> {
        Err(Error::internal("the store is not built yet"))
    }
}

/// Delete unused project stores (SQ-7). Returns the keys that were deleted.
pub fn clean_up(_home: &Path, _now_ms: i64) -> Result<Vec<String>> {
    Ok(Vec::new())
}

/// Rename a corrupt store so that a new one is created (SQ-6). `None` when the store is fine.
pub fn set_aside_corrupt(_project: &Project) -> Result<Option<PathBuf>> {
    Ok(None)
}
