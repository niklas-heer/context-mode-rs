//! A small helper process that starts the measured programs.
//!
//! Linux counts the memory of the parent into the peak RSS of a child, because the child shares it until `exec`. This
//! helper stays at a few megabytes, so it does not hide the real value. `/bin/true` in the table shows the floor.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use wait4::Wait4;

use crate::mcp::Env;

#[derive(Serialize, Deserialize)]
struct Job {
    argv: Vec<String>,
    cwd: PathBuf,
    env: Env,
    stdin: Option<PathBuf>,
}

/// One finished run. Wall time is from just before the process start until it has been reaped.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Run {
    pub wall_ms: f64,
    /// User plus system time of the process and of the children it waited for.
    pub cpu_ms: f64,
    pub rss_mib: f64,
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

pub struct Launcher {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Launcher {
    pub fn start() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Command::new(exe)
            .arg("launch")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start the launcher: {e}"))?;
        let stdin = child.stdin.take().ok_or("launcher has no stdin")?;
        let stdout = child.stdout.take().ok_or("launcher has no stdout")?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    pub fn run(
        &mut self,
        argv: &[String],
        cwd: &Path,
        env: &Env,
        stdin: Option<&Path>,
    ) -> Result<Run, String> {
        let job = Job {
            argv: argv.to_vec(),
            cwd: cwd.to_path_buf(),
            env: env.clone(),
            stdin: stdin.map(Path::to_path_buf),
        };
        let mut line = serde_json::to_string(&job).map_err(|e| e.to_string())?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .map_err(|e| format!("launcher is gone: {e}"))?;
        let mut reply = String::new();
        self.stdout
            .read_line(&mut reply)
            .map_err(|e| format!("launcher is gone: {e}"))?;
        serde_json::from_str::<Result<Run, String>>(&reply).map_err(|e| format!("launcher is gone: {e}"))?
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Main loop of the helper process.
pub fn serve() -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let reply = serde_json::from_str(&line)
            .map_err(|e| e.to_string())
            .and_then(|job| measure(&job));
        let text = serde_json::to_string(&reply).map_err(|e| e.to_string())?;
        writeln!(out, "{text}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn measure(job: &Job) -> Result<Run, String> {
    let (program, args) = job.argv.split_first().ok_or("empty command")?;
    let mut input = match &job.stdin {
        Some(path) => Some(File::open(path).map_err(|e| format!("{}: {e}", path.display()))?),
        None => None,
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&job.cwd)
        .env_clear()
        .envs(job.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let start = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    if let (Some(file), Some(mut pipe)) = (input.as_mut(), child.stdin.take()) {
        // A program may answer without reading everything. That closes the pipe and is not our error.
        let _ = std::io::copy(file, &mut pipe);
    }
    let mut stdout = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        pipe.read_to_end(&mut stdout).map_err(|e| e.to_string())?;
    }
    let mut stderr = Vec::new();
    if let Some(mut pipe) = child.stderr.take() {
        pipe.read_to_end(&mut stderr).map_err(|e| e.to_string())?;
    }
    let done = child.wait4().map_err(|e| e.to_string())?;
    let wall = start.elapsed();

    let kib = u32::try_from(done.rusage.maxrss / 1024).unwrap_or(u32::MAX);
    Ok(Run {
        wall_ms: wall.as_secs_f64() * 1e3,
        cpu_ms: (done.rusage.utime + done.rusage.stime).as_secs_f64() * 1e3,
        rss_mib: f64::from(kib) / 1024.0,
        ok: done.status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}
