//! The init helper. It runs trusted code in an untrusted place: inside the namespaces, before the interpreter.
//!
//! Order: close descriptors, limits, capabilities, no-new-privileges, Landlock, seccomp, exec (SB-7).

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, PidfdFlags, Resource, Rlimit, Signal, WaitOptions};
use rustix::thread::CapabilitySet;

use super::frame::{self, Limits, Setup};
use super::{landlock, seccomp};
use crate::INIT_COMMAND;

/// First line on standard error: the helper runs and waits for its setup.
pub const HELLO: &str = "\u{1}cm-sandbox-init\n";
/// Start of the second line, once everything is in force. The rest of the line is the Landlock ABI.
pub const READY: &str = "\u{1}cm-sandbox-ready ";
/// Argument that selects [`supervise`].
pub const SUPERVISE: &str = "supervise";

const FAILED: u8 = 126;
/// How long the supervisor tries to kill what is left of a run.
const REAP_LIMIT: Duration = Duration::from_millis(800);

pub fn main(args: &[OsString]) -> u8 {
    close_fds::set_fds_cloexec(3, &[]);
    let result = if args.first().is_some_and(|a| a == SUPERVISE) {
        supervise()
    } else {
        Err(confine_and_exec())
    };
    result.unwrap_or_else(|message| {
        let _ = writeln!(io::stderr(), "{message}");
        FAILED
    })
}

/// Returns only the reason for a failure.
fn confine_and_exec() -> String {
    if let Err(e) = io::stderr().write_all(HELLO.as_bytes()) {
        return format!("standard error cannot be written: {e}");
    }
    let (setup, source) = match frame::decode(&mut io::stdin().lock()) {
        Ok(decoded) => decoded,
        Err(e) => return format!("the sandbox setup could not be read: {e}"),
    };
    match confine(&setup, &source) {
        Ok(mut command) => {
            let error = command.exec();
            format!("{} could not be started: {error}", setup.program.display())
        }
        Err(message) => message,
    }
}

fn confine(setup: &Setup, source: &[u8]) -> Result<Command, String> {
    if setup.follow_parent {
        rustix::process::set_parent_process_death_signal(Some(Signal::KILL))
            .map_err(step("parent signal"))?;
        rustix::process::setsid().map_err(step("new session"))?;
    }
    if let Some((path, content)) = &setup.script {
        std::fs::write(path, content).map_err(step("script file"))?;
    }
    let input = match &setup.source {
        Some(path) => {
            std::fs::write(path, source).map_err(step("source file"))?;
            File::open(path)
        }
        None => File::open("/dev/null"),
    };
    let input = input.map_err(step("standard input"))?;
    std::env::set_current_dir(&setup.cwd).map_err(step("working directory"))?;
    let mut command = Command::new(&setup.program);
    command
        .args(&setup.args)
        .env_clear()
        .envs(&setup.env)
        .stdin(Stdio::from(input));

    limit(setup.limits).map_err(step("limits"))?;
    drop_capabilities().map_err(step("capabilities"))?;
    rustix::thread::set_no_new_privs(true).map_err(step("no-new-privileges"))?;
    let abi = setup.landlock.as_ref().map_or(Ok(0), landlock::restrict)?;
    if let Some(rules) = setup.seccomp {
        seccomp::apply(rules)?;
    }
    writeln!(io::stderr(), "{READY}{abi}").map_err(step("standard error"))?;
    Ok(command)
}

fn step<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String {
    move |e| format!("the sandbox step `{what}` failed: {e}")
}

fn limit(limits: Limits) -> rustix::io::Result<()> {
    let set = |resource, value: u64| {
        let hard = rustix::process::getrlimit(resource).maximum;
        let value = Some(hard.map_or(value, |h| h.min(value)));
        let new = Rlimit {
            current: value,
            maximum: value,
        };
        rustix::process::setrlimit(resource, new)
    };
    set(Resource::Fsize, limits.file_bytes)?;
    set(Resource::Nofile, limits.open_files)?;
    set(Resource::Core, 0)?;
    set(Resource::Cpu, limits.cpu_seconds)
}

fn drop_capabilities() -> rustix::io::Result<()> {
    let none = rustix::thread::CapabilitySets {
        effective: CapabilitySet::empty(),
        permitted: CapabilitySet::empty(),
        inheritable: CapabilitySet::empty(),
    };
    rustix::thread::clear_ambient_capability_set()?;
    rustix::thread::set_capabilities(None, none)
}

/// Used where no pid namespace exists. Becomes the parent of every orphan of the run, so that it can find and kill
/// processes that started their own session. The end of standard input means: stop the run. That also covers a
/// runner that died.
fn supervise() -> Result<u8, String> {
    let me = rustix::process::getpid();
    rustix::process::set_child_subreaper(Some(me)).map_err(step("subreaper"))?;
    let mut stdin = io::stdin().lock();
    let (setup, source) = frame::decode(&mut stdin).map_err(step("read setup"))?;
    let mut input = frame::encode(&setup).map_err(step("write setup"))?;
    input.extend(source);

    let binary = std::env::current_exe().map_err(step("own binary"))?;
    let mut child = Command::new(binary)
        .arg(INIT_COMMAND)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(step("start"))?;
    if let Some(mut pipe) = child.stdin.take() {
        // A failure here means that the child is gone. Its exit status says more.
        let _ = pipe.write_all(&input);
    }
    let pid = Pid::from_child(&child);
    let pidfd = rustix::process::pidfd_open(pid, PidfdFlags::empty()).map_err(step("watch"))?;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(step("wait"))? {
            break Some(status);
        }
        let mut fds = [
            PollFd::new(&stdin, PollFlags::IN),
            PollFd::new(&pidfd, PollFlags::IN),
        ];
        let _ = poll(&mut fds, None);
        let closed = !fds.first().is_some_and(|f| f.revents().is_empty());
        if closed && stdin.read(&mut [0; 64]).map_or(true, |n| n == 0) {
            break None;
        }
    };
    kill_descendants(me);
    Ok(status.map_or(FAILED, exit_code))
}

/// The shell's convention, which bubblewrap also uses.
fn exit_code(status: ExitStatus) -> u8 {
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or_default());
    u8::try_from(code).unwrap_or(FAILED)
}

/// Kill the children until there are none. Their children become ours when they die.
fn kill_descendants(me: Pid) {
    let until = Instant::now() + REAP_LIMIT;
    let list = format!("/proc/self/task/{}/children", me.as_raw_nonzero());
    while Instant::now() < until {
        for pid in std::fs::read_to_string(&list)
            .unwrap_or_default()
            .split_whitespace()
        {
            if let Some(pid) = pid.parse().ok().and_then(Pid::from_raw) {
                let _ = rustix::process::kill_process(pid, Signal::KILL);
            }
        }
        match rustix::process::wait(WaitOptions::NOHANG) {
            Err(_) => return,
            Ok(Some(_)) => {}
            Ok(None) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}
