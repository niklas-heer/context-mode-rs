//! Starting a run, moving its data, and ending it (EX-6, MC-7, `CAPTURE_MAX`).

use std::io::{self, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use cm_core::consts::CAPTURE_MAX;
use cm_core::exec::ExitKind;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, Signal};

use super::init::HELLO;

/// Longest time until a cancel is noticed.
const TICK: Duration = Duration::from_millis(25);
/// After the main process ended, processes that still hold the output get this long.
const DRAIN: Duration = Duration::from_millis(250);
/// After a stop, the supervisor gets this long to kill the process tree before it is killed itself.
const SUPERVISOR_GRACE: Duration = Duration::from_millis(400);
/// The kernel sends SIGKILL to a whole pid namespace at once, so after this time nothing in it runs code any more.
const NAMESPACE_GRACE: Duration = Duration::from_millis(500);
const CHUNK: usize = 65_536;
const BURST: usize = 16;

pub struct Job {
    pub command: Command,
    /// The setup frame, then the stored source.
    pub input: [Vec<u8>; 2],
    pub deadline: Instant,
    /// Name of the systemd scope that holds the run.
    pub scope: Option<String>,
    /// The init helper stays as the parent of the run, and the end of its input stops the run. Otherwise the command
    /// is bubblewrap, and its only child is the first process of a pid namespace.
    pub supervised: bool,
}

pub struct Finished {
    pub exit: ExitKind,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Why `watch` stopped the run.
    pub stopped: Option<String>,
}

struct Running {
    child: Child,
    scope: Option<String>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    supervised: bool,
    /// First process of the pid namespace. Its end is the end of all others.
    first: Option<OwnedFd>,
}

enum Stop {
    Because(ExitKind),
    Watch(String),
}

/// Runs to the end. `watch` is called now and then and can stop the run with a remark.
pub fn run(
    mut job: Job,
    cancelled: &dyn Fn() -> bool,
    watch: &mut dyn FnMut() -> Option<String>,
) -> io::Result<Finished> {
    job.command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = job.command.spawn()?;
    let mut running = Running {
        stdin: child.stdin.take(),
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        child,
        scope: job.scope,
        supervised: job.supervised,
        first: None,
    };
    let result = pump(&mut running, &job.input, job.deadline, cancelled, watch);
    if result.is_err() {
        let _ = running.kill();
    }
    result
}

fn pump(
    running: &mut Running,
    input: &[Vec<u8>; 2],
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
    watch: &mut dyn FnMut() -> Option<String>,
) -> io::Result<Finished> {
    for fd in [
        running.stdin.as_ref().map(AsFd::as_fd),
        running.stdout.as_ref().map(AsFd::as_fd),
        running.stderr.as_ref().map(AsFd::as_fd),
    ]
    .into_iter()
    .flatten()
    {
        rustix::io::ioctl_fionbio(fd, true)?;
    }
    let pidfd = rustix::process::pidfd_open(Pid::from_child(&running.child), PidfdFlags::empty())?;
    let mut pending: Vec<&[u8]> = input
        .iter()
        .rev()
        .map(Vec::as_slice)
        .filter(|b| !b.is_empty())
        .collect();
    let mut out = (Vec::new(), Vec::new());
    let mut status: Option<(ExitStatus, Instant)> = None;
    let mut stop = None;

    loop {
        if status.is_none() {
            status = running.child.try_wait()?.map(|s| (s, Instant::now()));
            if status.is_some() {
                running.end_namespace();
            }
        }
        let drained = running.stdout.is_none() && running.stderr.is_none();
        if let Some((status, ended)) = status
            && (drained || ended.elapsed() > DRAIN)
        {
            let (exit, stopped) = match stop {
                Some(Stop::Because(kind)) => (kind, None),
                Some(Stop::Watch(remark)) => (ExitKind::Signal(Signal::KILL.as_raw()), Some(remark)),
                None => (exit_kind(status), None),
            };
            return Ok(Finished {
                exit,
                stdout: out.0,
                stderr: out.1,
                stopped,
            });
        }

        if stop.is_none() {
            stop = if cancelled() {
                Some(Stop::Because(ExitKind::Cancelled))
            } else if Instant::now() >= deadline {
                Some(Stop::Because(ExitKind::Timeout))
            } else if out.0.len() + out.1.len() >= CAPTURE_MAX {
                Some(Stop::Because(ExitKind::OutputLimit))
            } else {
                watch().map(Stop::Watch)
            };
            if stop.is_some() && status.is_none() {
                status = Some((running.kill()?, Instant::now()));
            }
        }

        // No code reaches the sandbox before its first process is known.
        let ready = running.supervised || running.first.is_some();
        wait(running, &pidfd, ready && !pending.is_empty(), deadline)?;
        if ready {
            feed(&mut running.stdin, &mut pending, running.supervised);
        }
        fill(&mut running.stdout, &mut out.0, out.1.len())?;
        fill(&mut running.stderr, &mut out.1, out.0.len())?;
        // Looked for right after reading. The helper says nothing more before it has its input.
        if !ready && out.1.starts_with(HELLO.as_bytes()) {
            running.first = Some(only_child(&running.child)?);
        }
    }
}

fn wait(running: &Running, pidfd: &impl AsFd, writing: bool, deadline: Instant) -> io::Result<()> {
    let mut fds = vec![PollFd::new(pidfd, PollFlags::IN)];
    fds.extend(running.stdout.as_ref().map(|p| PollFd::new(p, PollFlags::IN)));
    fds.extend(running.stderr.as_ref().map(|p| PollFd::new(p, PollFlags::IN)));
    if writing {
        fds.extend(running.stdin.as_ref().map(|p| PollFd::new(p, PollFlags::OUT)));
    }
    let left = deadline.saturating_duration_since(Instant::now()).min(TICK);
    let timeout = Timespec::try_from(left).unwrap_or_default();
    match poll(&mut fds, Some(&timeout)) {
        Ok(_) | Err(rustix::io::Errno::INTR) => {
            // The pid descriptor stays readable after the end, so a process that keeps the output open would turn
            // this into a busy loop.
            let only_exit = fds.iter().skip(1).all(|f| f.revents().is_empty());
            let ended = fds.first().is_some_and(|f| !f.revents().is_empty());
            if ended && only_exit && fds.len() > 1 {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Write what fits. A closed pipe is no error: the program ended or does not want the rest.
fn feed(pipe: &mut Option<ChildStdin>, pending: &mut Vec<&[u8]>, keep_open: bool) {
    while let (Some(stdin), Some(rest)) = (pipe.as_mut(), pending.last_mut()) {
        match stdin.write(rest) {
            Ok(n) if n < rest.len() => *rest = rest.get(n..).unwrap_or_default(),
            Ok(_) => {
                pending.pop();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => pending.clear(),
        }
    }
    if pending.is_empty() && !keep_open {
        *pipe = None;
    }
}

/// Read what is there and keep it up to the limit for both outputs together. Closes the pipe at its end.
fn fill(pipe: &mut Option<impl io::Read>, into: &mut Vec<u8>, other: usize) -> io::Result<()> {
    let Some(reader) = pipe.as_mut() else {
        return Ok(());
    };
    let mut buffer = vec![0; CHUNK];
    // Bounded, so that a program that never stops printing cannot keep the loop from the clock.
    for _ in 0..BURST {
        let room = CAPTURE_MAX.saturating_sub(into.len() + other);
        match reader.read(&mut buffer) {
            Ok(0) => {
                *pipe = None;
                return Ok(());
            }
            Ok(n) => into.extend_from_slice(buffer.get(..n.min(room)).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn exit_kind(status: ExitStatus) -> ExitKind {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitKind::Code(code),
        (None, signal) => ExitKind::Signal(signal.unwrap_or_default()),
    }
}

fn only_child(parent: &Child) -> io::Result<OwnedFd> {
    let pid = parent.id();
    let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))?;
    let child = children.split_whitespace().next().and_then(|c| c.parse().ok());
    let child = child
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::other("bubblewrap has no child"))?;
    Ok(rustix::process::pidfd_open(child, PidfdFlags::empty())?)
}

impl Running {
    /// Kill the whole tree and wait for the direct child.
    ///
    /// The cgroup reaches every process. Without one, killing bubblewrap ends the pid namespace, and the supervisor
    /// hunts down its descendants.
    fn kill(&mut self) -> io::Result<ExitStatus> {
        self.stdin = None;
        let by_cgroup = self.kill_scope();
        if self.supervised && !by_cgroup {
            let until = Instant::now() + SUPERVISOR_GRACE;
            while Instant::now() < until {
                if let Some(status) = self.child.try_wait()? {
                    return Ok(status);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let _ = rustix::process::kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        self.child.kill()?;
        let status = self.child.wait()?;
        self.end_namespace();
        Ok(status)
    }

    /// Bubblewrap ends before its namespace does. Returning then would give background processes of the run a
    /// moment without the protection that the caller takes away next.
    fn end_namespace(&self) {
        let Some(first) = &self.first else {
            return;
        };
        let _ = rustix::process::pidfd_send_signal(first, Signal::KILL);
        let until = Instant::now() + NAMESPACE_GRACE;
        loop {
            let left =
                Timespec::try_from(until.saturating_duration_since(Instant::now())).unwrap_or_default();
            match poll(&mut [PollFd::new(first, PollFlags::IN)], Some(&left)) {
                Err(rustix::io::Errno::INTR) => {}
                _ => return,
            }
        }
    }

    fn kill_scope(&self) -> bool {
        let Some(scope) = &self.scope else {
            return false;
        };
        let Ok(text) = std::fs::read_to_string(format!("/proc/{}/cgroup", self.child.id())) else {
            return false;
        };
        let path = text.lines().find_map(|l| l.strip_prefix("0::"));
        let Some(path) = path.filter(|p| p.ends_with(scope.as_str())) else {
            return false;
        };
        let file = PathBuf::from(format!("/sys/fs/cgroup{path}/cgroup.kill"));
        std::fs::write(file, "1").is_ok()
    }
}
