//! Test stand-in for the `context-mode-rs` binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == cm_sandbox::INIT_COMMAND) {
        return ExitCode::from(cm_sandbox::init_main(&args.collect::<Vec<_>>()));
    }
    ExitCode::FAILURE
}
