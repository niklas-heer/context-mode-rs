//! Runs approved code in the strongest isolation that the machine offers.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cm_core::config::Config;
use cm_core::exec::{ApprovedExec, ExecOutcome, Language, Runner, SandboxStatus};
use cm_core::{CancelToken, Error, RequestCtx, Result};

/// Hidden subcommand under which the binary starts itself inside the namespaces.
pub const INIT_COMMAND: &str = "__sandbox-init";

pub struct Sandbox {
    _config: Arc<Config>,
    _binary: PathBuf,
}

impl Sandbox {
    /// `binary` is the running executable. It is mounted into the sandbox as the init helper.
    pub fn new(config: Arc<Config>, binary: &Path) -> Self {
        Self {
            _config: config,
            _binary: binary.to_path_buf(),
        }
    }
}

impl Runner for Sandbox {
    fn run(&self, _ctx: &RequestCtx, _exec: &ApprovedExec, _cancel: &CancelToken) -> Result<ExecOutcome> {
        Err(Error::internal("the sandbox is not built yet"))
    }

    fn probe(&self, _ctx: &RequestCtx) -> SandboxStatus {
        SandboxStatus {
            tier: None,
            details: BTreeMap::new(),
            problem: Some("not built yet".to_owned()),
        }
    }

    fn runtime(&self, _language: Language) -> Option<PathBuf> {
        None
    }
}

/// Entry point of [`INIT_COMMAND`]: apply limits, Landlock and seccomp, then replace this process with the
/// interpreter. Returns only when that failed, with the exit code.
pub fn init_main(_args: &[OsString]) -> u8 {
    126
}
