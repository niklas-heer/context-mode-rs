//! Language `morrow`: runs in our own process with a fuel and memory budget (SB-11).
//!
//! The script reaches the host only through the functions in [`INTERFACE`]: read a project file, read the stored
//! source, print.

use std::path::Path;
use std::time::Instant;

use cm_core::consts::CAPTURE_MAX;
use cm_core::exec::{ApprovedExec, ExecOutcome, ExitKind, Grant, Tier};
use cm_core::project::Project;
use cm_core::{CancelToken, Error, RequestCtx, Result};
use morrow::{
    CallError, CompileOptions, HostCtx, HostError, HostValue, IntoValue, Limits, Linker, RenderOptions,
    SourceSet, Step, Vm,
};

use crate::secrets::Secrets;

const INTERFACE: &str = r"/// Host functions for code that ctx_execute runs.

/// The text of a project file, or why it cannot be read. Relative paths start at the working directory.
pub extern fn read_file(path: String) -> Result<String, String>
/// Path of the file that the call named, if there is one.
pub extern fn file() -> Option<String>
/// Text of the stored source that the call named, if there is one.
pub extern fn source() -> Option<String>
/// Add text to the output. No line break is added.
pub extern fn print(text: String)
";

const LIMITS: Limits = Limits {
    fuel: 2_000_000_000,
    memory_bytes: 128 * 1_048_576,
    call_depth: 512,
};
/// Fuel between two looks at the clock and the cancellation.
const SLICE: u64 = 200_000;
const READ_MAX: u64 = 16 * 1_048_576;

struct State<'a> {
    project: &'a Project,
    secrets: Secrets,
    file: Option<String>,
    source: Option<String>,
    out: String,
    full: bool,
}

pub fn run(ctx: &RequestCtx, home: &Path, exec: &ApprovedExec, cancel: &CancelToken) -> Result<ExecOutcome> {
    let started = Instant::now();
    let request = exec.request();
    let deadline = crate::deadline(ctx, request.timeout);
    let mut state = State {
        project: &ctx.project,
        secrets: Secrets::new(home, &ctx.project.home),
        file: request.file.as_ref().map(|f| f.to_string_lossy().into_owned()),
        source: request.source.clone(),
        out: String::new(),
        full: false,
    };
    let stopped = || cancel.is_cancelled() || ctx.cancel.is_cancelled();
    let (exit, stderr) = match evaluate(&request.code, &mut state, deadline, stopped)? {
        End::Done => (ExitKind::Code(0), String::new()),
        End::Failed(text) => (ExitKind::Code(1), text),
        End::Stopped(kind) => (kind, String::new()),
    };
    Ok(ExecOutcome {
        exit,
        stdout: state.out,
        stderr,
        tier: Tier::Morrow,
        grant: Grant::default(),
        elapsed: started.elapsed(),
        notes: Vec::new(),
    })
}

enum End {
    Done,
    Failed(String),
    Stopped(ExitKind),
}

fn evaluate(code: &str, state: &mut State<'_>, deadline: Instant, stopped: impl Fn() -> bool) -> Result<End> {
    let mut sources = SourceSet::new();
    sources.add("host", INTERFACE).map_err(Error::internal)?;
    sources.add("main", code).map_err(Error::internal)?;
    let plain = RenderOptions::plain();
    let compiled = morrow::compile_with_sources(&sources, "main", &CompileOptions::default());
    let (program, sources) = match compiled {
        Ok(ok) => ok,
        Err(e) => return Ok(End::Failed(e.render(plain))),
    };
    let instance = match linker()?.instantiate(&program) {
        Ok(instance) => instance,
        Err(e) => {
            let text = format!("{e}. Use `import host`, which has read_file, file, source and print\n");
            return Ok(End::Failed(text));
        }
    };
    let failed = |e: CallError| match e {
        CallError::ExportNotFound(_) => End::Failed("the code needs `pub fn main() { … }`\n".to_owned()),
        CallError::Trap(_) => End::Failed(e.render(Some(&sources), plain)),
    };
    let mut vm = Vm::default();
    if let Err(e) = instance.start(&mut vm, "main", &[], LIMITS) {
        return Ok(failed(e));
    }
    loop {
        match instance.resume(&mut vm, state, SLICE) {
            Ok(Step::Done(outcome)) => {
                match outcome.value {
                    HostValue::Unit => {}
                    HostValue::String(text) => state.print(&text),
                    value => state.print(&format!("{}\n", value.format_canonical())),
                }
                return Ok(if state.full {
                    End::Stopped(ExitKind::OutputLimit)
                } else {
                    End::Done
                });
            }
            Ok(Step::Yielded) => {}
            Ok(Step::HostCall(_)) => {
                return Err(Error::internal("a host function was left without an answer"));
            }
            Err(_) if state.full => return Ok(End::Stopped(ExitKind::OutputLimit)),
            Err(e) => return Ok(failed(e)),
        }
        if stopped() {
            return Ok(End::Stopped(ExitKind::Cancelled));
        }
        if Instant::now() >= deadline {
            return Ok(End::Stopped(ExitKind::Timeout));
        }
    }
}

type Reply = Result<HostValue, HostError>;

fn linker<'a>() -> Result<Linker<State<'a>>> {
    let mut linker = Linker::new();
    // A script may also declare the functions itself, without the module.
    for prefix in ["host.", ""] {
        linker
            .bind(
                format!("{prefix}read_file"),
                |_, s: &mut State<'_>, args| match args {
                    [HostValue::String(path)] => reply(s.read(path)),
                    _ => wrong_arguments(),
                },
            )
            .and_then(|l| {
                l.bind(format!("{prefix}file"), |_: &mut HostCtx<'_>, s, _| {
                    reply(s.file.clone())
                })
            })
            .and_then(|l| l.bind(format!("{prefix}source"), |_, s, _| reply(s.source.clone())))
            .and_then(|l| {
                l.bind(format!("{prefix}print"), |_, s, args| match args {
                    [HostValue::String(text)] => {
                        s.print(text);
                        if s.full {
                            Err(HostError::new("too much output"))
                        } else {
                            Ok(HostValue::Unit)
                        }
                    }
                    _ => wrong_arguments(),
                })
            })
            .map_err(Error::internal)?;
    }
    Ok(linker)
}

fn reply(value: impl IntoValue) -> Reply {
    value.into_value().map_err(|e| HostError::new(e.to_string()))
}

fn wrong_arguments() -> Reply {
    Err(HostError::new("wrong arguments for a host function"))
}

impl State<'_> {
    fn print(&mut self, text: &str) {
        let room = CAPTURE_MAX.saturating_sub(self.out.len());
        self.full |= text.len() > room;
        self.out.push_str(cm_core::text::prefix(text, room));
    }

    /// The path that is opened is the one that was checked.
    fn read(&self, path: &str) -> Result<String, String> {
        let real = self
            .project
            .contain(Path::new(path))
            .map_err(|e| e.message().to_owned())?;
        let hidden = self
            .project
            .worktrees()
            .iter()
            .any(|w| self.secrets.hides(w, &real));
        if hidden || self.secrets.around(&real).is_some() {
            return Err(format!("{path} is not readable from a run"));
        }
        let meta = real.metadata().map_err(|e| format!("{path}: {e}"))?;
        if !meta.is_file() {
            return Err(format!("{path} is not a regular file"));
        }
        if meta.len() > READ_MAX {
            return Err(format!("{path} is larger than {} MiB", READ_MAX / 1_048_576));
        }
        let bytes = std::fs::read(&real).map_err(|e| format!("{path}: {e}"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}
