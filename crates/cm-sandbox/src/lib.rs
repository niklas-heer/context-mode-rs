//! Runs approved code in the strongest isolation that the machine offers.
//!
//! Requirement ids refer to `docs/behavior.md`, sections 4 and 8.

#[cfg(target_os = "linux")]
mod environment;
#[cfg(target_os = "linux")]
mod hints;
#[cfg(target_os = "linux")]
mod invocation;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod other;
mod script;
mod secrets;
mod toolbox;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cm_core::adapter::Env;
use cm_core::config::Config;
use cm_core::consts::EXEC_TIMEOUT_MS;
use cm_core::error::Code;
use cm_core::exec::{ApprovedExec, ExecOutcome, Language, Runner, SandboxStatus, Tier};
use cm_core::{CancelToken, Error, RequestCtx, Result};

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(not(target_os = "linux"))]
use other as os;

/// Hidden subcommand under which the binary starts itself inside the namespaces.
pub const INIT_COMMAND: &str = "__sandbox-init";

pub struct Sandbox {
    config: Arc<Config>,
    binary: PathBuf,
    env: Env,
    only: Option<Tier>,
    #[cfg(target_os = "linux")]
    host: linux::Host,
}

impl Sandbox {
    /// `binary` is the running executable. It is mounted into the sandbox as the init helper.
    pub fn new(config: Arc<Config>, binary: &Path) -> Self {
        // Without a home every run is refused, with the reason.
        Self::with_env(config, binary, Env::from_process().unwrap_or_default())
    }

    /// Like [`Self::new`], with the environment of the caller instead of the process.
    pub fn with_env(config: Arc<Config>, binary: &Path, env: Env) -> Self {
        Self {
            config,
            binary: binary.to_path_buf(),
            env,
            only: None,
            #[cfg(target_os = "linux")]
            host: linux::Host::default(),
        }
    }

    /// Use this tier or none. For tests and diagnosis.
    #[must_use]
    pub const fn only(mut self, tier: Tier) -> Self {
        self.only = Some(tier);
        self
    }
}

/// The end of a run that starts now. The time that the sandbox needs to find out what the machine offers, once per
/// process, is not taken from the run.
fn deadline(ctx: &RequestCtx, timeout: Duration) -> Instant {
    Instant::now() + ctx.remaining().map_or(timeout, |left| left.min(timeout))
}

impl Runner for Sandbox {
    fn run(&self, ctx: &RequestCtx, exec: &ApprovedExec, cancel: &CancelToken) -> Result<ExecOutcome> {
        let request = exec.request();
        let max = Duration::from_millis(EXEC_TIMEOUT_MS);
        if request.timeout.is_zero() || request.timeout > max {
            return Err(Error::invalid(format!(
                "timeoutMs must be from 1 to {EXEC_TIMEOUT_MS}"
            )));
        }
        if request.code.contains('\0') {
            return Err(Error::invalid("code must not contain a NUL byte"));
        }
        if !ctx.project.cwd.is_dir() {
            let cwd = ctx.project.cwd.display();
            return Err(Error::new(
                Code::NoProject,
                format!("the working directory {cwd} was deleted. Start the agent in an existing directory"),
            ));
        }
        if request.language == Language::Morrow {
            return script::run(ctx, &self.env.home, exec, cancel);
        }
        os::run(self, ctx, exec, cancel)
    }

    fn probe(&self, ctx: &RequestCtx) -> SandboxStatus {
        os::probe(self, ctx)
    }

    fn runtime(&self, language: Language) -> Option<PathBuf> {
        if language == Language::Morrow {
            return Some(self.binary.clone());
        }
        toolbox::Toolbox::new(&self.env, &self.config.sandbox.read_only_paths, &[])
            .ok()?
            .find(language)
    }
}

/// Entry point of [`INIT_COMMAND`]: apply limits, Landlock and seccomp, then replace this process with the
/// interpreter. Returns only when that failed, with the exit code.
pub fn init_main(args: &[OsString]) -> u8 {
    os::init_main(args)
}
