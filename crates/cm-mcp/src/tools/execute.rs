//! `ctx_execute`, and the parts of a run that `ctx_batch` shares.

use std::path::Path;
use std::time::Duration;

use cm_core::consts::{CAPTURE_MAX, EXEC_TIMEOUT_MS, OUTPUT_CAP, REPLACE_TRIGGER};
use cm_core::context::now_ms;
use cm_core::exec::{ApprovedExec, ExecOutcome, ExecRequest, ExitKind, Language};
use cm_core::policy::Recording;
use cm_core::store::{Format, NewEvent, NewSource, Origin, SourceId, WriteBatch};
use cm_core::text::{prefix, suffix};
use cm_core::{CancelToken, Error, RequestCtx, Result};
use serde_json::json;

use super::{Call, LABEL_MAX, usage};
use crate::ToolReply;
use crate::args::Args;
use crate::core::index_waiting;
use crate::text::{code_line, push_line};

const TOOL: &str = "ctx_execute";
/// Passages shown from an output that is stored whole.
const EXCERPT: usize = REPLACE_TRIGGER;
/// Most remarks of one run, and the length of each.
const NOTES_MAX: usize = 8;
const NOTE_MAX: usize = 400;

/// A run that ended, redacted and ready to store.
pub struct Finished {
    /// Output, then errors under a `[stderr]` line.
    pub text: String,
    pub bytes: usize,
    pub failed: bool,
    pub exit_code: Option<i32>,
    /// `exit 0 · 12 B · sandbox bwrap`.
    pub head: String,
    pub notes: Vec<String>,
    /// What the policy said about this run.
    pub recordings: Vec<Recording>,
}

impl Finished {
    pub fn new(call: &Call<'_>, language: Language, code: &str, outcome: &ExecOutcome) -> Self {
        let stdout = call.redact(&outcome.stdout);
        let stderr = call.redact(&outcome.stderr);
        let bytes = stdout.len() + stderr.len();
        let mut text = stdout;
        if !stderr.is_empty() {
            push_line(&mut text, "[stderr]");
            text.push_str(&stderr);
        }
        let stopped = match outcome.exit {
            ExitKind::Timeout => Some(format!(
                "The run was stopped after {} ms. What it printed until then is kept. It was not started again",
                outcome.elapsed.as_millis()
            )),
            ExitKind::OutputLimit => Some(format!(
                "The run printed more than {} MiB and was stopped. What it printed until then is kept",
                CAPTURE_MAX >> 20
            )),
            _ => None,
        };
        let notes = stopped.iter().chain(&outcome.notes).take(NOTES_MAX);
        Self {
            bytes,
            failed: super::exit::failed(outcome, language, code),
            exit_code: match outcome.exit {
                ExitKind::Code(code) => Some(code),
                _ => None,
            },
            head: format!(
                "{} · {bytes} B · sandbox {}",
                super::exit::describe(outcome.exit),
                outcome.tier.as_str()
            ),
            notes: notes.map(|n| call.label(n, NOTE_MAX)).collect(),
            recordings: Vec::new(),
            text,
        }
    }

    fn intro(&self) -> String {
        let mut out = format!("{}\n", self.head);
        for note in &self.notes {
            push_line(&mut out, &format!("note: {note}"));
        }
        out
    }

    /// The journal row, so that a failed run stays an open error after a compaction (HK-10).
    pub fn event(&self, tool: &str, code: &str) -> Option<NewEvent> {
        cm_session::run_row(tool, code, self.exit_code, self.failed, &self.text)
    }

    pub fn source(&self, label: String, key: String) -> NewSource {
        NewSource {
            label,
            format: output_format(&self.text),
            text: self.text.clone(),
            origin: Origin::Exec,
            replace_label: true,
            index_now: false,
            key: Some(key),
        }
    }
}

fn output_format(text: &str) -> Format {
    let json = text.trim_start().starts_with(['{', '['])
        && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok();
    if json { Format::Json } else { Format::Text }
}

/// `ctx_execute: <summary> · <first code line>` (EX-4, EX-13).
pub fn label(call: &Call<'_>, tool: &str, summary: Option<&str>, code: &str) -> String {
    let code = code_line(&call.redact(code), LABEL_MAX / 2);
    match summary {
        Some(summary) => format!("{tool}: {} · {code}", call.label(summary, LABEL_MAX / 3)),
        None => format!("{tool}: {code}"),
    }
}

struct Request<'a> {
    exec: ExecRequest,
    intent: Option<&'a str>,
    summary: Option<&'a str>,
    background: bool,
}

fn parse<'a>(call: &Call<'_>, args: &Args<'a>) -> Result<Request<'a>> {
    let languages = Language::ALL.map(|l| (l.as_str(), l));
    let language = args
        .choice("language", &languages)?
        .ok_or_else(|| Error::invalid("`language` is missing, for example \"shell\""))?;
    let code = args
        .text("code")?
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| Error::invalid("`code` is missing or empty"))?;
    let timeout = args.number("timeoutMs")?.unwrap_or(EXEC_TIMEOUT_MS);
    if !(1..=EXEC_TIMEOUT_MS).contains(&timeout) {
        return Err(Error::invalid(format!(
            "`timeoutMs` must be between 1 and {EXEC_TIMEOUT_MS}"
        )));
    }
    let exec = ExecRequest {
        language,
        code: code.to_owned(),
        file: args
            .filled("file")?
            .map(|f| call.ctx.project.contain(Path::new(f)))
            .transpose()?,
        source: None,
        timeout: Duration::from_millis(timeout),
        network: args.flag("network")?,
        write: args.flag("write")?,
    };
    Ok(Request {
        exec,
        intent: args.filled("intent")?,
        summary: args.filled("summary")?,
        background: args.flag("background")?,
    })
}

pub fn run(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let mut request = parse(call, args)?;
    if let Some(name) = args.filled("source")? {
        let store = call.store()?;
        let (id, _) = call.find(store.as_ref(), name, None)?;
        request.exec.source = Some(store.text(call.ctx, id)?);
    }
    let code = request.exec.code.clone();
    let language = request.exec.language;
    let (approved, recordings) = approve(call, request.exec)?;
    if request.background {
        return background(call, approved, recordings, request.summary);
    }
    let outcome = call.services.runner.run(call.ctx, &approved, &call.ctx.cancel)?;
    call.check_cancel()?;
    let done = Finished::new(call, language, &code, &outcome);
    let label = label(call, TOOL, request.summary, &code);
    Ok(reply(call, &done, label, &code, recordings, request.intent))
}

/// Ask the gate. The recording of a refusal is stored here, because no other row follows it.
pub fn approve(call: &Call<'_>, exec: ExecRequest) -> Result<(ApprovedExec, Vec<Recording>)> {
    let decided = call.services.policy.approve_exec(call.ctx, exec);
    let recordings = Vec::from_iter(decided.recording);
    match decided.value {
        Ok(approved) => Ok((approved, recordings)),
        Err(refused) => {
            if !recordings.is_empty() {
                let batch = WriteBatch {
                    recordings,
                    ..WriteBatch::default()
                };
                let _ = call.store().and_then(|store| store.commit(call.ctx, batch));
            }
            Err(refused)
        }
    }
}

fn reply(
    call: &Call<'_>,
    done: &Finished,
    label: String,
    code: &str,
    recordings: Vec<Recording>,
    intent: Option<&str>,
) -> ToolReply {
    let mut out = done.intro();
    let fits = out.len() + done.text.len() <= OUTPUT_CAP;
    let whole = fits && (intent.is_none() || done.text.len() <= REPLACE_TRIGGER);
    let query = match intent {
        Some(intent) => intent,
        None if done.failed => "error failed",
        None => "",
    };
    let search = |id: SourceId| search_lines(call, id, done.text.len(), intent);
    let returned = if whole {
        out.len() + done.text.len()
    } else {
        // The passages are chosen from the stored text, so their size is not known yet. This is the most it can be,
        // and statistics must not claim more than was saved.
        out.len() + search(SourceId(0)).len() + EXCERPT.min(done.text.len())
    };
    // Blank output has nothing to find, but a reply without all of it needs the stored text.
    let has_text = !whole || !done.text.trim().is_empty();
    let batch = WriteBatch {
        sources: has_text
            .then(|| done.source(label, call.redact(code)))
            .into_iter()
            .collect(),
        events: done.event(TOOL, &call.redact(code)).into_iter().collect(),
        recordings,
        usage: usage(TOOL, done.bytes as u64, returned as u64),
        ..WriteBatch::default()
    };
    let stored = call
        .store()
        .and_then(|store| store.commit(call.ctx, batch).map(|done| (store, done)));
    let mut is_error = done.failed;
    match stored {
        Ok(_) if whole => out.push_str(&done.text),
        Ok((store, rows)) => {
            let ids: Vec<_> = rows.sources.iter().map(|s| s.id).collect();
            let passages = store.excerpt(&done.text, output_format(&done.text), query, EXCERPT);
            let passages = prefix(&passages, EXCERPT);
            if passages.trim().is_empty() {
                push_line(&mut out, "No passage fits. The output starts with:");
                push_line(&mut out, prefix(&done.text, EXCERPT / 4));
            } else {
                push_line(&mut out, passages);
            }
            for id in ids {
                push_line(&mut out, &search(id));
            }
        }
        Err(e) => {
            let e = crate::text::line(&e.to_string(), NOTE_MAX);
            let note = format!("note: the output was not stored. {e}");
            if out.len() + note.len() + 1 + done.text.len() <= OUTPUT_CAP {
                push_line(&mut out, &note);
                out.push_str(&done.text);
                return ToolReply {
                    is_error,
                    ..ToolReply::text(out)
                };
            }
            // The run is over and must not run twice, so the reply keeps both ends of what cannot be stored.
            is_error = true;
            push_line(
                &mut out,
                &format!(
                    "{e}. The output could not be stored and only its start and end are shown. Print less, or write \
                     it to a file"
                ),
            );
            let half = (OUTPUT_CAP - out.len().min(OUTPUT_CAP)) / 2 - 16;
            push_line(&mut out, prefix(&done.text, half));
            push_line(&mut out, "[…]");
            out.push_str(suffix(&done.text, half));
        }
    }
    ToolReply {
        is_error,
        ..ToolReply::text(out)
    }
}

/// How to get the rest of a stored output.
fn search_lines(call: &Call<'_>, id: SourceId, bytes: usize, intent: Option<&str>) -> String {
    let query = crate::text::line(intent.unwrap_or("what you look for"), LABEL_MAX);
    let search = call.next(
        "ctx_search",
        &json!({ "queries": [query], "source": id.to_string() }),
    );
    format!(
        "The whole output is stored as {id} ({bytes} B).\nSearch it: {search}\nRead it in order: {}",
        call.read_call(id, 0)
    )
}

fn background(
    call: &Call<'_>,
    approved: ApprovedExec,
    recordings: Vec<Recording>,
    summary: Option<&str>,
) -> Result<ToolReply> {
    let Some(jobs) = call.jobs else {
        return Err(Error::invalid(
            "`background` needs a running server. Run this without it",
        ));
    };
    let mut handle = jobs.handle(call.ctx.now_ms);
    if let Some(summary) = summary {
        handle = format!("{handle} {}", call.label(summary, LABEL_MAX / 3));
    }
    let search = call.next(
        "ctx_search",
        &json!({ "queries": ["what you look for"], "source": handle }),
    );
    let read = call.next("ctx_search", &json!({ "queries": [""], "source": handle }));
    let reply = format!(
        "job {handle}\nIt runs in the background for at most {} s and ends with this server. When it has ended, its \
         output is stored under that label.\nSearch it: {search}\nRead it in order: {read}",
        approved.request().timeout.as_secs_f64()
    );
    let (services, ctx) = (call.services.clone(), call.ctx.clone());
    let (label, returned) = (handle.clone(), reply.len() as u64);
    jobs.start(&handle, move |cancel| {
        let ctx = RequestCtx {
            cancel: cancel.clone(),
            ..ctx
        };
        let result = services.runner.run(&ctx, &approved, &cancel);
        let ctx = RequestCtx {
            now_ms: now_ms(),
            ..ctx
        };
        let call = Call {
            services: &services,
            ctx: &ctx,
            jobs: None,
            env: None,
        };
        store_job(&call, &approved, result, recordings, label, returned, &cancel);
    })?;
    Ok(ToolReply::text(reply))
}

/// The stored text starts with the status, because nothing else will tell the model how the job ended.
fn store_job(
    call: &Call<'_>,
    approved: &ApprovedExec,
    result: Result<ExecOutcome>,
    recordings: Vec<Recording>,
    label: String,
    returned: u64,
    cancel: &CancelToken,
) {
    let request = approved.request();
    let key = call.redact(&request.code);
    let (source, event, produced) = match result {
        Ok(outcome) => {
            let done = Finished::new(call, request.language, &request.code, &outcome);
            let event = done.event(TOOL, &key);
            let mut source = done.source(label, key);
            source.text = done.intro() + &source.text;
            source.format = Format::Text;
            (source, event, done.bytes)
        }
        Err(e) => {
            let source = NewSource {
                label,
                text: format!("{}\n", call.redact(&e.to_string())),
                format: Format::Text,
                origin: Origin::Exec,
                replace_label: true,
                index_now: false,
                key: Some(key),
            };
            (source, None, 0)
        }
    };
    let batch = WriteBatch {
        sources: vec![source],
        events: event.into_iter().collect(),
        recordings,
        usage: usage(TOOL, produced as u64, returned),
        ..WriteBatch::default()
    };
    match call.store().and_then(|s| s.commit(call.ctx, batch).map(|_| s)) {
        Ok(store) => index_waiting(store.as_ref(), cancel),
        Err(e) => eprintln!("context-mode-rs: the output of a background job was not stored: {e}"),
    }
}
