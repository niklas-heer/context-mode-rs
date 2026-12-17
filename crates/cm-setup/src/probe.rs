//! Starts the binary the way an agent does and measures it (DR-2).

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cm_core::consts::{HOME_ENV, NAME};
use cm_core::{AgentId, Error, Result};
use serde_json::{Value, json};

use crate::Setup;
use crate::json::lookup;

const TIMEOUT: Duration = Duration::from_secs(5);

pub struct Answer {
    /// Until the process ended.
    pub time: Duration,
    /// What it wrote to stderr. A hook reports its own problems there and lets the agent continue (HK-1).
    pub complaint: String,
    out: String,
}

/// Send one harmless event, or one `hello` for agents with a bridge.
pub fn round_trip(setup: &Setup, agent: AgentId, in_process: bool) -> Result<Answer> {
    // The probe writes to a store of its own, so it leaves no rows in the user's.
    let base = setup.home.join("setup");
    crate::files::make_private_dir(&base)?;
    let dir = tempfile::Builder::new().prefix("probe-").tempdir_in(base)?;
    if in_process {
        let input = format!(
            "{}\n{}\n",
            json!({"v": 1, "id": 1, "type": "hello", "host": agent.as_str(), "hostVersion": "doctor"}),
            json!({"v": 1, "id": 2, "type": "bye"}),
        );
        let answer = start(setup, dir.path(), &["bridge", "--agent", agent.as_str()], &input)?;
        let hello = answer
            .out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok());
        return match hello.into_iter().find(|r| lookup(r, &["id"]) == 1) {
            Some(r) if lookup(&r, &["ok"]) == true => Ok(answer),
            Some(r) => {
                let why = lookup(&r, &["error"]).as_str();
                Err(Error::internal(why.unwrap_or("it refused the hello")))
            }
            None => Err(Error::internal("it gave no reply to hello")),
        };
    }
    let input = event(agent, dir.path()).to_string();
    let answer = start(setup, dir.path(), &["hook", "--agent", agent.as_str()], &input)?;
    if !answer.out.trim().is_empty() && serde_json::from_str::<Value>(&answer.out).is_err() {
        return Err(Error::internal("its reply is not JSON"));
    }
    Ok(answer)
}

/// A shell call about to run `true`, as the agent would send it.
fn event(agent: AgentId, cwd: &Path) -> Value {
    let session = format!("{NAME}-doctor");
    match agent {
        AgentId::CopilotCli | AgentId::VsCode => json!({
            "sessionId": session,
            "timestamp": 0,
            "cwd": cwd,
            "toolName": "bash",
            "toolArgs": "{\"command\":\"true\"}",
        }),
        _ => {
            let (name, tool) = match agent {
                AgentId::Gemini => ("BeforeTool", "run_shell_command"),
                AgentId::Qwen => ("PreToolUse", "run_shell_command"),
                AgentId::Kiro => ("PreToolUse", "execute_bash"),
                _ => ("PreToolUse", "Bash"),
            };
            json!({
                "hook_event_name": name,
                "session_id": session,
                "cwd": cwd,
                "tool_name": tool,
                "tool_input": {"command": "true"},
                "tool_use_id": "doctor",
            })
        }
    }
}

fn start(setup: &Setup, dir: &Path, args: &[&str], input: &str) -> Result<Answer> {
    let (out, err) = (dir.join("out"), dir.join("err"));
    let began = Instant::now();
    let mut child = Command::new(&setup.binary)
        .args(args)
        .env_clear()
        .envs(&setup.env.vars)
        .env(HOME_ENV, dir.join("home"))
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(File::create(&out)?)
        .stderr(File::create(&err)?)
        .spawn()
        .map_err(|e| Error::internal(format!("{} does not start: {e}", setup.binary.display())))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A process that ends without reading closes the pipe. Its exit code tells more than this error.
        let _ = stdin.write_all(input.as_bytes());
    }
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if began.elapsed() > TIMEOUT {
            child.kill()?;
            child.wait()?;
            return Err(Error::internal("it did not end within 5 s"));
        }
        std::thread::sleep(Duration::from_micros(200));
    };
    let time = began.elapsed();
    if !status.success() {
        return Err(Error::internal(format!("it ended with {status}")));
    }
    Ok(Answer {
        time,
        complaint: std::fs::read_to_string(err)?,
        out: std::fs::read_to_string(out)?,
    })
}
