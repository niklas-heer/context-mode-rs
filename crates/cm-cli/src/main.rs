//! The `context-mode-rs` binary. The only place that names concrete implementations.

mod app;
mod args;
mod hook;
mod ops;
mod out;
mod policy;
mod query;
mod serve;
mod setup;
mod stores;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let (first, rest) = args
        .split_first()
        .map_or((None, &[][..]), |(f, r)| (f.to_str(), r));
    ExitCode::from(match first {
        Some(cm_sandbox::INIT_COMMAND) => cm_sandbox::init_main(rest),
        // Agents start this for every tool call, so it skips the argument parser.
        Some("hook") if !hook::asks_for_help(rest) => hook::run(rest),
        _ => args::run(),
    })
}
