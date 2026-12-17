//! Writes and removes our entries in agent configuration, and checks an installation.

use std::path::PathBuf;

use cm_core::adapter::Env;
use cm_core::ops::{Change, Check};
use cm_core::{AgentId, Error, Result};

pub struct Setup {
    pub env: Env,
    /// Absolute path written into every entry.
    pub binary: PathBuf,
    /// Our data directory. Holds the backup used by `remove`.
    pub home: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// With the place that proves it.
    Installed(String),
    Missing,
}

/// One file before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    /// `None` when the file does not exist.
    pub before: Option<String>,
    /// `None` to delete it.
    pub after: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub agent: Option<AgentId>,
    /// Empty when everything is in place.
    pub files: Vec<FileChange>,
}

impl Setup {
    pub fn detect(&self, _agent: AgentId) -> Found {
        Found::Missing
    }

    /// What `setup` would change. Fails on a file that does not parse. Writes nothing.
    pub fn plan(&self, _agent: AgentId) -> Result<Plan> {
        Err(Error::internal("setup is not built yet"))
    }

    pub fn plan_removal(&self, _agent: AgentId) -> Result<Plan> {
        Err(Error::internal("setup is not built yet"))
    }

    /// Write, verify, and restore every file byte for byte if a step fails (SU-1, SU-4).
    pub fn apply(&self, _plan: &Plan) -> Result<Vec<Change>> {
        Err(Error::internal("setup is not built yet"))
    }

    /// Text for `setup --print`, for people who edit their own files.
    pub fn manual(&self, _agent: AgentId) -> Result<String> {
        Err(Error::internal("setup is not built yet"))
    }

    /// Doctor rows about one agent: entry, hooks, round trip, double registration.
    pub fn checks(&self, _agent: AgentId) -> Vec<Check> {
        Vec::new()
    }
}
