//! What this machine offers. Found out once per process with small real runs, because files in `/proc` and version
//! numbers do not tell whether user namespaces work.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use cm_core::config::SandboxConfig;
use cm_core::exec::Tier;
use cm_core::text::{first_line, prefix};

use super::landlock;
use super::plan::{Mount, Plan, namespaces};
use super::scratch::{Scratch, sweep};
/// Trusted places for `bwrap` and `systemd-run`. `PATH` is not asked, so a checkout cannot supply them.
const TOOL_DIRS: &[&str] = &[
    "/usr/bin",
    "/bin",
    "/usr/local/bin",
    "/run/current-system/sw/bin",
    "/run/wrappers/bin",
];

/// Older kernels let a confined process send signals to every process of the user.
pub const LANDLOCK_MIN: u8 = 6;

static NEXT_SCOPE: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
pub struct Host(OnceLock<Facts>);

#[derive(Debug, Clone)]
pub struct Facts {
    pub bwrap: Result<Bwrap, String>,
    pub landlock: Result<u8, String>,
    pub scope: Option<Scope>,
}

#[derive(Debug, Clone)]
pub struct Bwrap {
    pub program: PathBuf,
    /// Writes to the worktree can be caught and dropped.
    pub overlay: bool,
}

/// Transient cgroup scopes of the user's systemd.
#[derive(Debug, Clone)]
pub struct Scope {
    program: PathBuf,
    runtime_dir: String,
    memory_mb: u64,
    max_processes: u32,
    /// With systemd 253 or newer, only the process that asked for too much dies, not the whole scope.
    keeps_rest: bool,
    pub limits_memory: bool,
    pub limits_processes: bool,
}

impl Host {
    pub fn facts(&self, config: &SandboxConfig, runtime_dir: Option<&str>, base: &Path) -> &Facts {
        self.0.get_or_init(|| {
            sweep(base, None);
            Facts {
                bwrap: find_bwrap(base),
                landlock: find_landlock(),
                scope: runtime_dir.and_then(|dir| Scope::find(config, dir)),
            }
        })
    }
}

impl Facts {
    /// The strongest tier, or the only one that is wanted. The error has the reason and the fix in one line.
    pub fn tier(&self, only: Option<Tier>, allow_unconfined: bool) -> Result<Tier, String> {
        let wants = |tier| only.is_none_or(|t| t == tier);
        if wants(Tier::Bwrap) && self.bwrap.is_ok() {
            return Ok(Tier::Bwrap);
        }
        if wants(Tier::Landlock) && self.landlock.is_ok() {
            return Ok(Tier::Landlock);
        }
        if wants(Tier::None) && allow_unconfined {
            return Ok(Tier::None);
        }
        Err(self
            .problem()
            .unwrap_or_else(|| "the wanted sandbox tier is not available".to_owned()))
    }

    /// Why a stronger tier is missing.
    pub fn problem(&self) -> Option<String> {
        let bwrap = self.bwrap.as_ref().err()?;
        Some(match &self.landlock {
            Ok(_) => bwrap.clone(),
            Err(landlock) => format!("{bwrap}; {landlock}"),
        })
    }
}

impl Scope {
    fn find(config: &SandboxConfig, runtime_dir: &str) -> Option<Self> {
        let scope = Self {
            program: tool("systemd-run")?,
            runtime_dir: runtime_dir.to_owned(),
            memory_mb: config.memory_mb,
            max_processes: config.max_processes,
            keeps_rest: true,
            limits_memory: false,
            limits_processes: false,
        };
        let older = Self {
            keeps_rest: false,
            ..scope.clone()
        };
        scope.check().or_else(|| older.check())
    }

    /// systemd drops a limit silently when the controller is not delegated to the user, so ask the kernel.
    fn check(mut self) -> Option<Self> {
        const SCRIPT: &str =
            "cd /sys/fs/cgroup\"$(cut -d: -f3- /proc/self/cgroup)\" && cat memory.max pids.max";
        let (mut command, _) = self.command(Path::new("/bin/sh"));
        let output = command.args(["-c", SCRIPT]).stdin(Stdio::null()).output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut limits = text.split_whitespace().map(|l| l != "max");
        self.limits_memory = limits.next()?;
        self.limits_processes = limits.next()?;
        Some(self)
    }

    /// A command that starts `program` in a new scope, and the name of the scope. systemd-run replaces itself with
    /// the program, so the process id stays the same.
    pub fn command(&self, program: &Path) -> (Command, String) {
        let number = NEXT_SCOPE.fetch_add(1, Ordering::Relaxed);
        let name = format!("context-mode-rs-{}-{number}.scope", std::process::id());
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .args(["--user", "--scope", "--quiet", "--collect", "--unit", &name])
            .args(["-p", &format!("MemoryMax={}M", self.memory_mb)])
            .args(["-p", "MemorySwapMax=0"])
            .args(["-p", &format!("TasksMax={}", self.max_processes)])
            .args(self.keeps_rest.then_some("--property=OOMPolicy=continue"))
            .arg("--")
            .arg(program);
        (command, name)
    }

    pub fn describe(&self) -> (Option<String>, Option<String>) {
        (
            self.limits_memory
                .then(|| format!("cgroup, {} MiB", self.memory_mb)),
            self.limits_processes
                .then(|| format!("cgroup, {}", self.max_processes)),
        )
    }
}

pub fn tool(name: &str) -> Option<PathBuf> {
    TOOL_DIRS
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
}

fn find_bwrap(base: &Path) -> Result<Bwrap, String> {
    let program = tool("bwrap").ok_or("bubblewrap is not installed. Install the package bubblewrap")?;
    let try_run = |plan: Plan| -> Result<(), String> {
        let mut args = ["--ro-bind", "/", "/"].map(OsString::from).to_vec();
        args.extend(namespaces(false));
        args.extend(plan.into_args());
        args.push(tool("true").unwrap_or_else(|| "/bin/true".into()).into());
        let output = Command::new(&program)
            .env_clear()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        Err(prefix(first_line(&String::from_utf8_lossy(&output.stderr)), 200).to_owned())
    };
    if try_overlay(base, &try_run).is_ok() {
        return Ok(Bwrap {
            program,
            overlay: true,
        });
    }
    match try_run(Plan::default()) {
        Ok(()) => Ok(Bwrap {
            program,
            overlay: false,
        }),
        Err(e) => Err(explain_bwrap(&e)),
    }
}

/// Same file system as in a real run, because not every file system can hold the upper layer.
fn try_overlay(base: &Path, try_run: &impl Fn(Plan) -> Result<(), String>) -> Result<(), String> {
    let scratch = Scratch::create(base).map_err(|e| e.to_string())?;
    let sub = |name| scratch.sub(name).map_err(|e| e.to_string());
    let (lower, upper, work) = (sub("lower")?, sub("upper")?, sub("work")?);
    let mut plan = Plan::default();
    plan.add("/tmp", Mount::Overlay { lower, upper, work });
    try_run(plan)
}

fn explain_bwrap(error: &str) -> String {
    let sysctl = |name: &str| {
        std::fs::read_to_string(format!("/proc/sys/{name}"))
            .ok()
            .map(|v| v.trim().to_owned())
    };
    let is = |name: &str, value: &str| sysctl(name).as_deref() == Some(value);
    if is("kernel/apparmor_restrict_unprivileged_userns", "1") {
        "AppArmor blocks user namespaces for bubblewrap. Load a profile for bwrap that allows `userns` (Ubuntu: \
         package apparmor-profiles, profile bwrap-userns-restrict)"
            .to_owned()
    } else if is("user/max_user_namespaces", "0") || is("kernel/unprivileged_userns_clone", "0") {
        "user namespaces are switched off. Set sysctl user.max_user_namespaces=15000 and, on Debian, \
         kernel.unprivileged_userns_clone=1"
            .to_owned()
    } else {
        format!("bubblewrap does not work here ({error}). Inside a container, allow user namespaces")
    }
}

fn find_landlock() -> Result<u8, String> {
    match landlock::kernel_abi() {
        0 => Err(
            "the kernel has no Landlock. Use Linux 6.2 or newer with landlock in the `lsm` list".to_owned(),
        ),
        abi if abi < LANDLOCK_MIN => Err(format!("Landlock ABI {abi} is too old. Use Linux 6.12 or newer")),
        abi => Ok(abi),
    }
}
