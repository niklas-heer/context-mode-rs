//! `hook --agent <id>`: one event on stdin, one reply on stdout (HK-1).
//!
//! Every problem of ours ends with exit code 0 and an empty reply, so the agent continues.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};

use cm_core::consts::HOOK_INPUT_MAX;
use cm_core::context::now_ms;
use cm_core::{AgentId, Error, Result};

use crate::app::App;
use crate::out;

pub fn asks_for_help(args: &[OsString]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

pub fn run(args: &[OsString]) -> u8 {
    answer(args).unwrap_or_else(|e| {
        out::fail(&e);
        0
    })
}

fn answer(args: &[OsString]) -> Result<u8> {
    let agent = agent_of(args)?;
    let mut input = Vec::new();
    let limit = HOOK_INPUT_MAX as u64 + 1;
    std::io::stdin().lock().take(limit).read_to_end(&mut input)?;
    if input.len() > HOOK_INPUT_MAX {
        return Err(Error::invalid("the event is larger than 64 MiB"));
    }
    let app = App::new()?;
    let reply = cm_hook::run(&app.services(agent)?, &app.env, &input, now_ms());
    out::say(&reply.stdout)?;
    let _ = std::io::stderr().lock().write_all(reply.stderr.as_bytes());
    Ok(reply.exit)
}

fn agent_of(args: &[OsString]) -> Result<AgentId> {
    let args: Vec<_> = args.iter().map(|a| a.to_string_lossy()).collect();
    let value = match args.as_slice() {
        [flag, value] if flag == "--agent" => value,
        [both] => both.strip_prefix("--agent=").unwrap_or_default(),
        _ => "",
    };
    if value.is_empty() {
        return Err(Error::invalid("usage: context-mode-rs hook --agent <id>"));
    }
    value.parse()
}
