//! Everything the hook pipeline, the MCP server and the bridge need. Built once by the binary.

use std::path::PathBuf;
use std::sync::Arc;

use crate::adapter::Adapter;
use crate::config::Config;
use crate::exec::Runner;
use crate::fetch::Fetcher;
use crate::ops::Ops;
use crate::policy::PolicyEngine;
use crate::store::Stores;

#[derive(Clone)]
pub struct Services {
    pub home: PathBuf,
    pub config: Arc<Config>,
    pub adapter: Arc<dyn Adapter>,
    pub stores: Arc<dyn Stores>,
    pub policy: Arc<dyn PolicyEngine>,
    pub runner: Arc<dyn Runner>,
    pub fetcher: Arc<dyn Fetcher>,
    pub ops: Arc<dyn Ops>,
}
