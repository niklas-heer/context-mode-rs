//! Systems without a sandbox tier. Only the in-process language `morrow` works there.

use std::collections::BTreeMap;
use std::ffi::OsString;

use cm_core::error::Code;
use cm_core::exec::{ApprovedExec, ExecOutcome, SandboxStatus};
use cm_core::{CancelToken, Error, RequestCtx, Result};

use crate::Sandbox;

const PROBLEM: &str = "no sandbox exists for this operating system yet. Use language morrow, or run on Linux";

pub fn run(
    _sandbox: &Sandbox,
    _ctx: &RequestCtx,
    _exec: &ApprovedExec,
    _cancel: &CancelToken,
) -> Result<ExecOutcome> {
    Err(Error::new(Code::NoSandbox, PROBLEM))
}

pub fn probe(_sandbox: &Sandbox, _ctx: &RequestCtx) -> SandboxStatus {
    SandboxStatus {
        tier: None,
        details: BTreeMap::new(),
        problem: Some(PROBLEM.to_owned()),
    }
}

pub fn init_main(_args: &[OsString]) -> u8 {
    126
}
