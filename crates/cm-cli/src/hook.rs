//! `hook --agent <id>`: one event on stdin, one reply on stdout (HK-1).
//!
//! Every problem of ours ends with exit code 0 and an empty reply, so the agent continues.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;

use cm_core::consts::HOOK_INPUT_MAX;
use cm_core::context::now_ms;
use cm_core::{AgentId, Error, Result};

use crate::app::App;
use crate::out;

pub fn asks_for_help(args: &[OsString]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

pub fn run(args: &[OsString]) -> u8 {
    let parsed = parse(args);
    parsed.map_or_else(|e| ignore(&e), |(agent, home)| reply(agent, home))
}

pub fn reply(agent: AgentId, home: Option<PathBuf>) -> u8 {
    answer(agent, home).unwrap_or_else(|e| ignore(&e))
}

fn ignore(problem: &Error) -> u8 {
    out::fail(problem);
    0
}

fn answer(agent: AgentId, home: Option<PathBuf>) -> Result<u8> {
    let mut input = Vec::new();
    let limit = HOOK_INPUT_MAX as u64 + 1;
    std::io::stdin().lock().take(limit).read_to_end(&mut input)?;
    if input.len() > HOOK_INPUT_MAX {
        return Err(Error::invalid("the event is larger than 64 MiB"));
    }
    let app = App::at(home)?;
    let reply = cm_hook::run(&app.services(agent), &app.env, &input, now_ms());
    out::say(&reply.stdout)?;
    let _ = std::io::stderr().lock().write_all(reply.stderr.as_bytes());
    Ok(reply.exit)
}

fn parse(args: &[OsString]) -> Result<(AgentId, Option<PathBuf>)> {
    let (mut agent, mut home) = (None, None);
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let text = flag.to_string_lossy();
        let (name, value) = match text.split_once('=') {
            Some((name, value)) => (name, Some(OsString::from(value))),
            None => (&*text, args.next().cloned()),
        };
        match (name, value) {
            ("--agent", Some(value)) => agent = Some(value.to_string_lossy().parse()?),
            ("--home", Some(value)) => home = Some(value.into()),
            _ => return Err(usage()),
        }
    }
    Ok((agent.ok_or_else(usage)?, home))
}

fn usage() -> Error {
    Error::invalid("usage: context-mode-rs hook --agent <id> [--home <dir>]")
}
