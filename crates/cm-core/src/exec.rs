//! Running code in the sandbox.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::context::{CancelToken, RequestCtx};
use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Shell,
    Python,
    Javascript,
    Typescript,
    Powershell,
    Ruby,
    Perl,
    Go,
    Php,
    Lua,
    /// Runs inside our process with a fuel and memory budget.
    Morrow,
}

impl Language {
    pub const ALL: [Self; 11] = [
        Self::Shell,
        Self::Python,
        Self::Javascript,
        Self::Typescript,
        Self::Powershell,
        Self::Ruby,
        Self::Perl,
        Self::Go,
        Self::Php,
        Self::Lua,
        Self::Morrow,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Python => "python",
            Self::Javascript => "javascript",
            Self::Typescript => "typescript",
            Self::Powershell => "powershell",
            Self::Ruby => "ruby",
            Self::Perl => "perl",
            Self::Go => "go",
            Self::Php => "php",
            Self::Lua => "lua",
            Self::Morrow => "morrow",
        }
    }
}

/// A request, as the model made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest {
    pub language: Language,
    pub code: String,
    /// Real path, already checked with [`crate::project::Project::contain`].
    pub file: Option<PathBuf>,
    /// Stored text (EX-2b): standard input, and a read-only file named by `CTX_SOURCE`.
    pub source: Option<String>,
    pub timeout: Duration,
    /// Ask for network access. The policy decides.
    pub network: bool,
    /// Ask that changes to the worktree persist. The policy decides.
    pub write: bool,
}

/// What a run may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Grant {
    pub network: bool,
    /// False: the run sees a private writable copy of the worktree, and its changes are dropped.
    pub write: bool,
}

/// A request that passed the gate. [`crate::policy::Gate::approve_exec`] is the only producer outside tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedExec {
    request: ExecRequest,
    grant: Grant,
}

impl ApprovedExec {
    /// Call this only from an implementation of [`crate::policy::Gate`], after its checks.
    pub const fn from_gate(request: ExecRequest, grant: Grant) -> Self {
        Self { request, grant }
    }

    pub const fn request(&self) -> &ExecRequest {
        &self.request
    }

    pub const fn grant(&self) -> Grant {
        self.grant
    }
}

/// The isolation that was in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Namespaces through bubblewrap, plus Landlock, seccomp and limits.
    Bwrap,
    /// Landlock, seccomp and limits. The worktree is read-only, and a run that asks to write is refused (SB-8).
    Landlock,
    /// In process, capability bounded.
    Morrow,
    /// No isolation. Only after explicit permission in the user's config.
    None,
}

impl Tier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bwrap => "bwrap",
            Self::Landlock => "landlock",
            Self::Morrow => "morrow",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    Code(i32),
    Signal(i32),
    Timeout,
    Cancelled,
    /// The run printed more than `CAPTURE_MAX` and was stopped. What was captured is kept.
    OutputLimit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutcome {
    pub exit: ExitKind,
    /// Decoded with replacement characters.
    pub stdout: String,
    pub stderr: String,
    pub tier: Tier,
    pub grant: Grant,
    pub elapsed: Duration,
    /// One-line remarks, for example that the network is off or that changed files were dropped.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxStatus {
    pub tier: Option<Tier>,
    /// Guarantees in force, such as `memory: cgroup` or `processes: pid namespace`.
    pub details: BTreeMap<String, String>,
    /// Why a stronger tier is not available, and the fix.
    pub problem: Option<String>,
}

pub trait Runner: Send + Sync {
    /// Runs to the end. `Err` only when the run could not start. A non-zero exit is an outcome.
    fn run(&self, ctx: &RequestCtx, exec: &ApprovedExec, cancel: &CancelToken) -> Result<ExecOutcome>;

    /// Start a real sandboxed process and report what holds.
    fn probe(&self, ctx: &RequestCtx) -> SandboxStatus;

    /// Runtime found for a language, for doctor.
    fn runtime(&self, language: Language) -> Option<PathBuf>;
}
