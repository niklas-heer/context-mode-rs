//! Child processes: run one to its end, and look at process trees through `/proc`.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Longest wait for something that should take milliseconds. Generous, because the machine may be busy.
pub const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Finished {
    /// `None` when a signal ended the process.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub elapsed: Duration,
}

impl Finished {
    pub fn out(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn err(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// Requires exit code 0 and gives stdout.
    #[track_caller]
    pub fn ok(&self) -> String {
        assert_eq!(
            self.code,
            Some(0),
            "stdout: {}\nstderr: {}",
            self.out(),
            self.err()
        );
        self.out()
    }
}

/// Runs to the end with `stdin` as input. Panics when it takes longer than [`PATIENCE`].
#[track_caller]
pub fn run(mut command: Command, stdin: &[u8]) -> Finished {
    let start = Instant::now();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    let mut input = child.stdin.take().unwrap();
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    thread::scope(|s| {
        // A child may exit without reading its input.
        s.spawn(move || input.write_all(stdin));
        let out = s.spawn(move || {
            let mut b = Vec::new();
            out.read_to_end(&mut b).map(|_| b)
        });
        let err = s.spawn(move || {
            let mut b = Vec::new();
            err.read_to_end(&mut b).map(|_| b)
        });
        let status = wait(&mut child, PATIENCE);
        if status.is_none() {
            drop(child.kill());
            drop(child.wait());
        }
        let finished = Finished {
            code: status.and_then(|s| s.code()),
            stdout: out.join().unwrap().unwrap(),
            stderr: err.join().unwrap().unwrap(),
            elapsed: start.elapsed(),
        };
        assert!(
            status.is_some(),
            "{command:?} did not end. stderr: {}",
            finished.err()
        );
        finished
    })
}

/// Waits for the end of `child`, at most `limit`.
pub fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let mut status = None;
    until(limit, || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    status
}

/// Polls until `done` holds. False when `limit` passes first.
pub fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// A `sleep` that no other process on the machine runs, so a test can find it from outside the sandbox.
#[derive(Debug, Clone)]
pub struct Sleeper(String);

impl Default for Sleeper {
    fn default() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(format!("7200.{}{n:03}", std::process::id()))
    }
}

impl Sleeper {
    /// The shell command.
    pub fn command(&self) -> String {
        format!("sleep {}", self.0)
    }

    /// Live processes that run exactly this `sleep`.
    pub fn pids(&self) -> Vec<u32> {
        pids()
            .into_iter()
            .filter(|&pid| {
                let args = cmdline(pid);
                args.len() == 2 && args[1] == self.0 && !is_zombie(pid)
            })
            .collect()
    }

    #[track_caller]
    pub fn wait_started(&self, count: usize) {
        assert!(
            until(PATIENCE, || self.pids().len() >= count),
            "{} of {count} processes started",
            self.pids().len()
        );
    }

    #[track_caller]
    pub fn assert_gone_within(&self, limit: Duration) {
        assert!(
            until(limit, || self.pids().is_empty()),
            "still alive: {:?}",
            self.pids()
        );
    }
}

/// Direct and indirect children of `pid`.
pub fn descendants(pid: u32) -> Vec<u32> {
    let all: Vec<(u32, u32)> = pids().into_iter().filter_map(|p| Some((p, parent(p)?))).collect();
    let mut found = vec![pid];
    let mut i = 0;
    while let Some(&current) = found.get(i) {
        found.extend(all.iter().filter(|(_, pp)| *pp == current).map(|(p, _)| *p));
        i += 1;
    }
    found.remove(0);
    found
}

pub fn is_alive(pid: u32) -> bool {
    stat(pid).is_some() && !is_zombie(pid)
}

/// User and system time in clock ticks (1/100 s on Linux).
pub fn cpu_ticks(pid: u32) -> u64 {
    let fields = stat(pid).expect("the process is gone");
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}

/// Start time in clock ticks since boot. Together with the pid it names one process.
pub fn start_time(pid: u32) -> Option<u64> {
    stat(pid)?.get(19)?.parse().ok()
}

pub fn cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// Targets of the open file descriptors.
pub fn open_files(pid: u32) -> Vec<PathBuf> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_link(e.path()).ok())
        .collect()
}

pub fn cmdline(pid: u32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect()
}

fn pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect()
}

fn parent(pid: u32) -> Option<u32> {
    stat(pid)?.get(1)?.parse().ok()
}

fn is_zombie(pid: u32) -> bool {
    stat(pid).is_none_or(|f| f[0] == "Z")
}

/// Fields of `/proc/<pid>/stat` from the state on. The name before it may hold spaces.
fn stat(pid: u32) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = text.rsplit_once(')')?;
    Some(rest.split_whitespace().map(str::to_owned).collect())
}

/// Read and write system calls since the start. An idle process makes none.
pub fn io_calls(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/io"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("syscr:") || l.starts_with("syscw:"))
        .filter_map(|l| l.split_once(": ")?.1.trim().parse::<u64>().ok())
        .sum()
}

/// True when one of `names` is a program in the system directories that tests put on `PATH`.
pub fn installed(names: &[&str]) -> bool {
    ["/usr/local/bin", "/usr/bin", "/bin"]
        .iter()
        .any(|dir| names.iter().any(|n| std::path::Path::new(dir).join(n).is_file()))
}
