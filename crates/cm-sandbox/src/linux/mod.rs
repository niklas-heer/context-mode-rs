//! The Linux tiers: `bwrap`, `landlock` and, only when the user's config says so, none.

mod frame;
mod host;
mod init;
mod landlock;
mod plan;
mod probe;
mod process;
mod protect;
mod scratch;
mod seccomp;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use cm_core::error::Code;
use cm_core::exec::{ApprovedExec, ExecOutcome, ExecRequest, ExitKind, Grant, Language, Tier};
use cm_core::text::prefix;
use cm_core::{CancelToken, Error, RequestCtx, Result};

pub use host::Host;
pub use init::main as init_main;
pub use probe::probe;

use crate::environment::{Places, child_env};
use crate::invocation::Invocation;
use crate::secrets::Secrets;
use crate::toolbox::{Root, SYSTEM, Toolbox};
use crate::{INIT_COMMAND, Sandbox, hints};
use frame::{Landlock, Limits, Seccomp, Setup};
use host::{Bwrap, Facts};
use plan::{Mount, PRIVATE, Plan};
use scratch::Scratch;

const FILE_BYTES: u64 = 512 * 1_048_576;
const OPEN_FILES: u64 = 16_384;
/// Size of each private memory file system. Its pages also count against the memory limit of the cgroup.
const MEMORY_DIR_BYTES: u64 = 1 << 30;
/// Most bytes that a run may write to the disk of the host.
const SCRATCH_BYTES: u64 = 4 << 30;
/// Names in a remark about changed files (EX-12).
const NAMES_SHOWN: usize = 5;
const SCAN_TIME: Duration = Duration::from_secs(2);

pub fn run(
    sandbox: &Sandbox,
    ctx: &RequestCtx,
    exec: &ApprovedExec,
    cancel: &CancelToken,
) -> Result<ExecOutcome> {
    let cancelled = || cancel.is_cancelled() || ctx.cancel.is_cancelled();
    let case = Case::new(sandbox, ctx, exec.request(), exec.grant())?;
    let deadline = crate::deadline(ctx, exec.request().timeout);
    case.execute(deadline, &cancelled).map(|(outcome, _)| outcome)
}

/// One run: what was asked, and what the host has for it.
struct Case<'a> {
    sandbox: &'a Sandbox,
    ctx: &'a RequestCtx,
    request: &'a ExecRequest,
    grant: Grant,
    toolbox: Toolbox,
    secrets: Secrets,
    program: PathBuf,
    /// Another worktree of the project, when the file argument lies there.
    neighbour: Option<PathBuf>,
    base: PathBuf,
    facts: &'a Facts,
    tier: Tier,
}

/// A run that is ready to start. Fields are dropped in this order at the end.
struct Prepared {
    placeholders: Option<protect::Placeholders>,
    _lock: Option<protect::WriteLock>,
    scratch: Scratch,
    command: Command,
    scope: Option<String>,
    supervised: bool,
    setup: Setup,
    /// Pairs of overlay layer and original, to find dropped changes.
    layers: Vec<(PathBuf, PathBuf)>,
}

impl<'a> Case<'a> {
    fn new(
        sandbox: &'a Sandbox,
        ctx: &'a RequestCtx,
        request: &'a ExecRequest,
        grant: Grant,
    ) -> Result<Self> {
        let project = &ctx.project;
        let config = &sandbox.config.sandbox;
        let worktrees = project.worktrees();
        let toolbox = Toolbox::new(&sandbox.env, &config.read_only_paths, &worktrees)?;
        let secrets = Secrets::new(&toolbox.home, &project.home);
        for dir in [Some(&project.worktree), project.git_common_dir.as_ref()]
            .into_iter()
            .flatten()
        {
            refuse_private(dir, &toolbox.home, &secrets)?;
        }
        let program = toolbox
            .find(request.language)
            .ok_or_else(|| Toolbox::missing(request.language))?;
        let neighbour = match &request.file {
            Some(file) => {
                let file = project.contain(file)?;
                let mut homes = worktrees.iter().filter(|w| file.starts_with(w));
                if file.starts_with(&project.worktree) {
                    None
                } else {
                    homes.next().cloned()
                }
            }
            None => None,
        };
        if let Some(dir) = &neighbour {
            refuse_private(dir, &toolbox.home, &secrets)?;
        }
        let runtime_dir = sandbox.env.var("XDG_RUNTIME_DIR");
        let base = scratch::base(&project.home, runtime_dir, &project.worktree)?;
        let facts = sandbox.host.facts(config, runtime_dir, &base);
        let tier = facts
            .tier(sandbox.only, config.allow_unconfined)
            .map_err(|why| Error::new(Code::NoSandbox, why))?;
        Ok(Self {
            sandbox,
            ctx,
            request,
            grant,
            toolbox,
            secrets,
            program,
            neighbour,
            base,
            facts,
            tier,
        })
    }

    /// The second value is the Landlock ABI that the init helper reported.
    fn execute(&self, deadline: Instant, cancelled: &dyn Fn() -> bool) -> Result<(ExecOutcome, u8)> {
        let started = Instant::now();
        let clock = SystemTime::now();
        let stop = || cancelled() || Instant::now() >= deadline;
        let Some(mut run) = self.prepare(deadline, &stop)? else {
            let exit = if cancelled() {
                ExitKind::Cancelled
            } else {
                ExitKind::Timeout
            };
            return Ok((
                self.outcome(exit, started, String::new(), String::new(), Vec::new()),
                0,
            ));
        };
        let source = self.request.source.clone().unwrap_or_default().into_bytes();
        let job = process::Job {
            command: std::mem::replace(&mut run.command, Command::new("")),
            input: [frame::encode(&run.setup)?, source],
            deadline,
            scope: run.scope.take(),
            supervised: run.supervised,
        };
        let mut quota = Quota::new(run.scratch.path());
        let finished = process::run(job, cancelled, &mut || quota.check())?;

        let (abi, stderr) = match ready(&finished.stderr) {
            Some((abi, rest)) => (abi, rest),
            None if matches!(finished.exit, ExitKind::Code(_)) => return Err(not_started(&finished.stderr)),
            None => (0, without_hello(&finished.stderr)),
        };
        let stdout = String::from_utf8_lossy(&finished.stdout).into_owned();
        let stderr = String::from_utf8_lossy(stderr).into_owned();
        let mut notes: Vec<String> = finished.stopped.into_iter().collect();
        notes.extend(self.remark_on_limits(finished.exit));
        notes.extend(self.remark_on_changes(&mut run, clock));
        notes.extend(hints::notes(
            finished.exit,
            &stdout,
            &stderr,
            self.grant,
            self.tier,
        ));
        Ok((self.outcome(finished.exit, started, stdout, stderr, notes), abi))
    }

    fn outcome(
        &self,
        exit: ExitKind,
        started: Instant,
        stdout: String,
        stderr: String,
        notes: Vec<String>,
    ) -> ExecOutcome {
        ExecOutcome {
            exit,
            stdout,
            stderr,
            tier: self.tier,
            grant: self.grant,
            elapsed: started.elapsed(),
            notes,
        }
    }

    /// `None` when `stop` came first.
    fn prepare(&self, deadline: Instant, stop: &dyn Fn() -> bool) -> Result<Option<Prepared>> {
        match (self.tier, &self.facts.bwrap) {
            (Tier::Bwrap, Ok(bwrap)) => self.prepare_bwrap(bwrap, deadline, stop),
            (tier, _) => self
                .prepare_supervised(tier == Tier::Landlock, deadline)
                .map(Some),
        }
    }

    fn prepare_bwrap(
        &self,
        bwrap: &Bwrap,
        deadline: Instant,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Prepared>> {
        let project = &self.ctx.project;
        let (tree, home) = (&project.worktree, &self.toolbox.home);
        let private = Path::new(PRIVATE);
        let scratch = Scratch::create(&self.base)?;
        let memory = |mode| Mount::Memory {
            bytes: MEMORY_DIR_BYTES,
            mode,
        };
        let mut plan = Plan::default();
        let mut writable = vec![home.clone(), "/tmp".into(), "/var/tmp".into(), "/dev".into()];
        let mut layers = Vec::new();
        let mut lock = None;
        let mut placeholders = None;

        plan.system(self.grant.network);
        plan.add("/tmp", memory("1777"));
        plan.add("/var/tmp", memory("1777"));
        plan.add(home, memory("0700"));
        if self.sandbox.env.home != *home {
            plan.add(&self.sandbox.env.home, Mount::Link(home.clone()));
        }
        for root in self.roots() {
            plan.add(&root.path, Mount::ReadOnly(root.real.clone()));
        }
        // Without its cache, go compiles the standard library in every run.
        let go_cache = home.join(".cache/go-build");
        if self.request.language == Language::Go && bwrap.overlay && go_cache.is_dir() {
            plan.add(&go_cache, Mount::MemoryOverlay(go_cache.clone()));
        }
        if let Some(dir) = &self.neighbour {
            plan.read_only(dir);
        }

        let common = project.git_common_dir.as_ref().filter(|d| !d.starts_with(tree));
        let mut overlay = |plan: &mut Plan, dir: &PathBuf, name: &str| -> Result<()> {
            let (upper, work) = (
                scratch.sub(&format!("{name}-upper"))?,
                scratch.sub(&format!("{name}-work"))?,
            );
            let lower = dir.clone();
            layers.push((upper.clone(), lower.clone()));
            plan.add(dir, Mount::Overlay { lower, upper, work });
            Ok(())
        };
        if self.grant.write {
            let Some(held) = protect::WriteLock::acquire(&self.base, tree, stop)? else {
                return Ok(None);
            };
            scratch::sweep(&self.base, Some(&held));
            let Some((protection, made)) = protect::prepare(tree, &project.cwd, scratch.path(), &held, stop)?
            else {
                return Ok(None);
            };
            (lock, placeholders) = (Some(held), Some(made));
            plan.add(tree, Mount::Writable(tree.clone()));
            for path in protection.pinned {
                plan.add(path.clone(), Mount::Writable(path));
            }
            for path in protection.read_only {
                plan.read_only(path);
            }
            if let Some(dir) = common {
                plan.read_only(dir);
            }
            writable.push(tree.clone());
        } else if bwrap.overlay {
            overlay(&mut plan, tree, "tree")?;
            writable.push(tree.clone());
            if let Some(dir) = common {
                overlay(&mut plan, dir, "git")?;
                writable.push(dir.clone());
            }
        } else {
            plan.read_only(tree);
            if let Some(dir) = common {
                plan.read_only(dir);
            }
        }
        for root in self.visible() {
            for secret in self.secrets.below(&root.real) {
                let rest = secret.strip_prefix(&root.real).unwrap_or(secret);
                plan.hide(&root.path.join(rest));
            }
        }
        let source_bytes = self.source_bytes();
        let bytes = 16 * 1_048_576 + self.request.code.len() as u64 + source_bytes;
        plan.add(private, Mount::Memory { bytes, mode: "0700" });
        let helper = private.join("init");
        plan.add(&helper, Mount::ReadOnly(self.sandbox.binary.clone()));

        let (mut command, scope) = self.command(&bwrap.program);
        command
            .args(plan::namespaces(self.grant.network))
            .args(plan.into_args())
            .args(["--remount-ro", "/", "--chdir", "/", "--"])
            .arg(helper)
            .arg(INIT_COMMAND);
        let places = Places {
            search: &self.toolbox.search,
            home,
            tmp: Path::new("/tmp"),
        };
        let abi = self.facts.landlock.as_ref().copied().unwrap_or_default();
        let mut setup = self.setup(private, &places, deadline);
        setup.landlock = Some(Landlock {
            read: vec!["/".into()],
            write: writable,
            ..Landlock::default()
        });
        setup.seccomp = Some(Seccomp {
            internet: true,
            // A network namespace does not hide the sockets that host programs have in visible directories.
            unix: abi >= LANDLOCK_UNIX,
            no_namespaces: false,
        });
        Ok(Some(Prepared {
            placeholders,
            _lock: lock,
            scratch,
            command,
            scope,
            supervised: false,
            setup,
            layers,
        }))
    }

    /// The `landlock` tier, and no tier at all.
    fn prepare_supervised(&self, confined: bool, deadline: Instant) -> Result<Prepared> {
        if confined && self.grant.write {
            return Err(Error::new(
                Code::NoSandbox,
                "write access needs the bwrap tier, because Landlock cannot protect .git/hooks and agent \
                 configuration. Install bubblewrap, or run without write",
            ));
        }
        if confined
            && let Some(secret) = self
                .visible()
                .find_map(|r| self.secrets.below(&r.real).next().map(Path::to_owned))
        {
            return Err(Error::new(
                Code::NoSandbox,
                format!(
                    "the landlock tier cannot hide {}. Install bubblewrap",
                    secret.display()
                ),
            ));
        }
        let scratch = Scratch::create(&self.base)?;
        let (home, tmp, private) = (scratch.sub("home")?, scratch.sub("tmp")?, scratch.sub("private")?);
        let places = Places {
            search: &self.toolbox.search,
            home: &home,
            tmp: &tmp,
        };
        let mut setup = self.setup(&private, &places, deadline);
        setup.follow_parent = true;
        let rustup = self.toolbox.home.join(".rustup");
        if rustup.is_dir() {
            setup
                .env
                .insert("RUSTUP_HOME".to_owned(), rustup.to_string_lossy().into_owned());
        }
        if confined {
            let network = self.grant.network;
            let mut read: Vec<PathBuf> = SYSTEM
                .iter()
                .chain(plan::ETC)
                .chain(READABLE)
                .map(PathBuf::from)
                .collect();
            read.extend(network.then(|| plan::RESOLVER.into()));
            read.extend(self.visible().map(|r| r.real));
            read.push(private);
            let mut write: Vec<PathBuf> = DEVICES.iter().map(PathBuf::from).collect();
            write.extend([home, tmp]);
            setup.landlock = Some(Landlock {
                read,
                write,
                no_network: !network,
                min_abi: host::LANDLOCK_MIN,
            });
            setup.seccomp = Some(Seccomp {
                internet: network,
                unix: false,
                no_namespaces: true,
            });
        }
        let (mut command, scope) = self.command(&self.sandbox.binary);
        command.args([INIT_COMMAND, init::SUPERVISE]);
        Ok(Prepared {
            placeholders: None,
            _lock: None,
            scratch,
            command,
            scope,
            supervised: true,
            setup,
            layers: Vec::new(),
        })
    }

    fn command(&self, program: &Path) -> (Command, Option<String>) {
        if let Some(scope) = &self.facts.scope {
            let (command, name) = scope.command(program);
            return (command, Some(name));
        }
        let mut command = Command::new(program);
        command.env_clear();
        (command, None)
    }

    fn setup(&self, private: &Path, places: &Places<'_>, deadline: Instant) -> Setup {
        let request = self.request;
        let cwd = &self.ctx.project.cwd;
        let pass = &self.sandbox.config.sandbox.pass_env;
        let invocation = Invocation::new(request.language, &self.program, &request.code, private, cwd);
        let mut env = child_env(&self.sandbox.env, pass, places, self.grant.network);
        env.extend(invocation.env.into_iter().map(|(k, v)| (k.to_owned(), v)));
        let mut set =
            |name: &str, path: &Path| env.insert(name.to_owned(), path.to_string_lossy().into_owned());
        if let Some(file) = &request.file {
            set("CTX_FILE", file);
        }
        let source = request.source.is_some().then(|| private.join("source"));
        if let Some(path) = &source {
            set("CTX_SOURCE", path);
        }
        let seconds = deadline.saturating_duration_since(Instant::now()).as_secs() + 1;
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        Setup {
            program: self.program.clone(),
            args: invocation.args,
            env,
            cwd: cwd.clone(),
            script: invocation.script,
            source,
            source_bytes: self.source_bytes(),
            limits: Limits {
                file_bytes: FILE_BYTES,
                open_files: OPEN_FILES,
                cpu_seconds: seconds.saturating_mul(cores),
            },
            landlock: None,
            seccomp: None,
            follow_parent: false,
        }
    }

    fn source_bytes(&self) -> u64 {
        self.request.source.as_ref().map_or(0, |s| s.len() as u64)
    }

    /// Toolchains and configured directories that the worktree mount does not already cover.
    fn roots(&self) -> impl Iterator<Item = &Root> {
        let tree = &self.ctx.project.worktree;
        self.toolbox
            .roots
            .iter()
            .filter(move |r| !r.path.starts_with(tree))
    }

    /// Every part of the host's files that the run can read, except system directories.
    fn visible(&self) -> impl Iterator<Item = Root> {
        let project = &self.ctx.project;
        let same = |p: &PathBuf| Root {
            path: p.clone(),
            real: p.clone(),
        };
        self.roots()
            .cloned()
            .chain([&project.worktree].map(same))
            .chain(project.git_common_dir.iter().map(same))
            .chain(self.neighbour.iter().map(same))
    }

    fn remark_on_limits(&self, exit: ExitKind) -> Option<String> {
        const KILLED: i32 = 128 + 9;
        let killed = matches!(exit, ExitKind::Code(KILLED) | ExitKind::Signal(9 | 15));
        let memory = self.facts.scope.as_ref().is_some_and(|s| s.limits_memory);
        let limit = self.sandbox.config.sandbox.memory_mb;
        (killed && memory)
            .then(|| format!("The run was killed. The usual reason is the memory limit of {limit} MiB"))
    }

    /// EX-12 without write access, SB-2 with it.
    fn remark_on_changes(&self, run: &mut Prepared, clock: SystemTime) -> Vec<String> {
        let tree = &self.ctx.project.worktree;
        if self.tier == Tier::None {
            return vec!["This run had no isolation. Its changes persist".to_owned()];
        }
        if run.placeholders.take().is_some() {
            let until = Instant::now() + SCAN_TIME;
            let (names, complete) = protect::changed_executables(tree, clock, until);
            let mut notes = Vec::new();
            if !names.is_empty() {
                notes.push(format!(
                    "Review before use, a program outside the sandbox may execute: {}",
                    shorten(&names)
                ));
            }
            if !complete {
                notes.push("The worktree is too large to check every changed file".to_owned());
            }
            return notes;
        }
        let mut names = Vec::new();
        for (upper, lower) in &run.layers {
            let changes = scratch::changes(upper, lower);
            if lower.starts_with(tree) {
                names.extend(changes);
            } else if !changes.is_empty() {
                names.push(".git".to_owned());
            }
        }
        if names.is_empty() {
            return Vec::new();
        }
        let fix = if self.sandbox.config.sandbox.allow_write {
            "write: true keeps them"
        } else {
            "write: true keeps them, when the user's config has sandbox.allow_write = true"
        };
        vec![format!("Changes dropped: {}. {fix}", shorten(&names))]
    }
}

/// First Landlock ABI that tells the Unix sockets of a run from those of host programs.
const LANDLOCK_UNIX: u8 = 9;

/// Kernel information that runtimes read. The directories of other processes stay closed.
const READABLE: &[&str] = &[
    "/proc/self",
    "/proc/cpuinfo",
    "/proc/filesystems",
    "/proc/loadavg",
    "/proc/meminfo",
    "/proc/stat",
    "/proc/sys/kernel",
    "/proc/sys/vm",
    "/proc/uptime",
    "/proc/version",
    "/sys/devices/system/cpu",
];
const DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
];

/// A home or a credential directory as project would put private files in view.
fn refuse_private(dir: &Path, home: &Path, secrets: &Secrets) -> Result<()> {
    let reason = if home.starts_with(dir) {
        "contains the home directory".to_owned()
    } else if let Some(secret) = secrets.around(dir) {
        format!("lies inside {}", secret.display())
    } else {
        return Ok(());
    };
    Err(Error::new(
        Code::Denied,
        format!(
            "{} {reason}, which runs must not see. Start the agent in a project directory",
            dir.display()
        ),
    ))
}

/// The ABI and the program's own output, if the helper got to the end.
fn ready(stderr: &[u8]) -> Option<(u8, &[u8])> {
    let rest = without_hello(stderr).strip_prefix(init::READY.as_bytes())?;
    let end = rest.iter().position(|b| *b == b'\n')?;
    let (abi, rest) = rest.split_at_checked(end)?;
    let abi = std::str::from_utf8(abi).ok()?.parse().ok()?;
    Some((abi, rest.get(1..)?))
}

fn without_hello(stderr: &[u8]) -> &[u8] {
    stderr.strip_prefix(init::HELLO.as_bytes()).unwrap_or(stderr)
}

fn not_started(stderr: &[u8]) -> Error {
    let text = String::from_utf8_lossy(without_hello(stderr));
    let text = text.trim();
    let reason = if text.is_empty() {
        "no reason given"
    } else {
        prefix(text, 300)
    };
    Error::new(Code::NoSandbox, format!("the sandbox did not start: {reason}"))
}

fn shorten(names: &[String]) -> String {
    let shown = names.get(..NAMES_SHOWN).unwrap_or(names);
    let more = names.len() - shown.len();
    let list = shown.join(", ");
    if more == 0 {
        list
    } else {
        format!("{list} and {more} more")
    }
}

/// Watches how much a run writes to the host's disk.
struct Quota {
    dir: PathBuf,
    next: Instant,
}

impl Quota {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            next: Instant::now() + Duration::from_secs(1),
        }
    }

    fn check(&mut self) -> Option<String> {
        let now = Instant::now();
        if now < self.next {
            return None;
        }
        let used = scratch::usage(&self.dir);
        // At most five percent of the time goes into looking.
        self.next = now + (now.elapsed() * 20).max(Duration::from_secs(1));
        (used > SCRATCH_BYTES).then(|| {
            format!(
                "Stopped: the run wrote more than {} GiB of files",
                SCRATCH_BYTES >> 30
            )
        })
    }
}
