//! `ctx_stats`, `ctx_doctor`, `ctx_upgrade` and `ctx_purge`.

use cm_core::consts::{OUTPUT_CAP, REPORT_CAP};
use cm_core::ops::{Check, OpsReport, Status};
use cm_core::store::{Format, NewSource, Origin, Purge, SourceId, WriteBatch};
use cm_core::text::prefix;
use cm_core::{Error, RequestCtx, Result, SessionId};
use serde_json::Value;

use super::{Call, LABEL_MAX};
use crate::ToolReply;
use crate::args::Args;
use crate::text::{line, push_line};

/// Store a report of ours, so that a shorter reply can point to it.
fn keep(call: &Call<'_>, label: &str, text: &str) -> Result<SourceId> {
    let batch = WriteBatch {
        sources: vec![NewSource {
            label: label.to_owned(),
            text: call.redact(text),
            format: Format::Text,
            origin: Origin::Report,
            replace_label: true,
            index_now: false,
            key: None,
        }],
        ..WriteBatch::default()
    };
    let done = call.store()?.commit(call.ctx, batch)?;
    done.sources
        .first()
        .map(|s| s.id)
        .ok_or_else(|| Error::internal("the store returned no handle for the report"))
}

pub fn stats(call: &Call<'_>) -> Result<ToolReply> {
    let text = cm_session::stats_report(&call.store()?.usage(call.ctx)?);
    if text.len() <= OUTPUT_CAP {
        return Ok(ToolReply::text(text));
    }
    let id = keep(call, "ctx_stats report", &text)?;
    let more = format!("More: {}", call.read_call(id, 0));
    let mut out = prefix(&text, OUTPUT_CAP - more.len() - 2).to_owned();
    push_line(&mut out, &more);
    Ok(ToolReply::text(out))
}

pub fn doctor(call: &Call<'_>) -> ToolReply {
    let mut checks = call.services.ops.doctor(call.ctx);
    if let Err(e) = call.store() {
        let known = checks
            .iter()
            .any(|c| c.status == Status::Fail && c.detail.contains(e.message()));
        if !known {
            checks.push(Check::fail(
                "store",
                format!("the store of this project does not open. {e}"),
                format!(
                    "run `context-mode-rs doctor --fix`. The file is {}",
                    call.ctx.project.db_path().display()
                ),
            ));
        }
    }
    let table = table(&checks, |c| row(c, usize::MAX));
    if table.len() <= REPORT_CAP {
        return ToolReply::text(table);
    }
    match keep(call, "ctx_doctor report", &table) {
        Ok(id) => ToolReply::text(short_report(&checks, &call.read_call(id, 0))),
        // Without a store nothing can be looked up later, so the reply has all that fits into one.
        Err(_) if table.len() <= OUTPUT_CAP => ToolReply::text(table),
        Err(_) => ToolReply::text(short_report(&checks, "run `context-mode-rs doctor` in a shell")),
    }
}

pub fn doctor_without_project(error: &Error) -> ToolReply {
    let fix = "start the agent in an existing directory, or start the server with `--workspace <dir>`";
    let check = Check::fail("project", error.to_string(), fix);
    ToolReply::text(table(&[check], |c| row(c, usize::MAX)))
}

const TABLE_HEAD: &str = "| check | status | detail | fix |\n|---|---|---|---|\n";

fn table(checks: &[Check], row: impl Fn(&Check) -> String) -> String {
    checks
        .iter()
        .fold(TABLE_HEAD.to_owned(), |out, check| out + &row(check))
}

/// One row with cells of at most `max` bytes.
fn row(check: &Check, max: usize) -> String {
    let cell = |s: &str| line(&s.replace('|', "\\|"), max);
    let status = match check.status {
        Status::Pass => "PASS",
        Status::Warn => "WARN",
        Status::Fail => "FAIL",
    };
    let fix = check.fix.as_deref().unwrap_or_default();
    format!(
        "| {} | {status} | {} | {} |\n",
        check.id,
        cell(&check.detail),
        cell(fix)
    )
}

/// Every FAIL row, then as many others as fit into `REPORT_CAP` (DR-3).
fn short_report(checks: &[Check], rest: &str) -> String {
    let count = |status| checks.iter().filter(|c| c.status == status).count();
    let (fails, warns) = (count(Status::Fail), count(Status::Warn));
    let footer = format!(
        "{fails} FAIL, {warns} WARN, {} PASS. Whole report: {rest}",
        count(Status::Pass)
    );
    let room = REPORT_CAP - (footer.len() + 1).min(REPORT_CAP);
    let mut out = TABLE_HEAD.to_owned();
    // Both cells of a FAIL row share its part of the room. 64 bytes are the rest of the row.
    let cell = (room.saturating_sub(out.len()) / fails.max(1)).saturating_sub(64) / 2;
    let order = [Status::Fail, Status::Warn, Status::Pass];
    for check in order
        .iter()
        .flat_map(|s| checks.iter().filter(move |c| c.status == *s))
    {
        let text = row(check, cell.clamp(8, 400));
        if check.status == Status::Fail || out.len() + text.len() <= room {
            out.push_str(&text);
        }
    }
    out + &footer
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Upgrade,
    Uninstall,
}

pub fn upgrade(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let modes = [("upgrade", Mode::Upgrade), ("uninstall", Mode::Uninstall)];
    let mode = args.choice("mode", &modes)?.unwrap_or(Mode::Upgrade);
    let delete = args.flag("confirmDelete")?;
    if delete && mode == Mode::Upgrade {
        return Err(Error::invalid(
            "`confirmDelete` works only with mode \"uninstall\"",
        ));
    }
    let report = match mode {
        Mode::Upgrade => call.services.ops.upgrade(call.ctx)?,
        Mode::Uninstall => call.services.ops.uninstall(call.ctx, delete)?,
    };
    Ok(ToolReply {
        stop_server: report.stop_server,
        ..ToolReply::text(ops_text(mode, &report))
    })
}

fn ops_text(mode: Mode, report: &OpsReport) -> String {
    let name = match mode {
        Mode::Upgrade => "upgrade",
        Mode::Uninstall => "uninstall",
    };
    let mut out = format!("{name}: {} changes", report.changes.len());
    let changes = report
        .changes
        .iter()
        .map(|c| format!("- {}: {}", line(&c.target, 300), line(&c.action, 300)));
    let notes = report.notes.iter().map(|n| line(n, 600));
    let mut left_out = 0;
    for text in changes.chain(notes) {
        // After an uninstall there is no store to keep the rest in, so the reply only counts it.
        if out.len() + text.len() + 256 > OUTPUT_CAP {
            left_out += 1;
        } else {
            push_line(&mut out, &text);
        }
    }
    if left_out > 0 {
        push_line(
            &mut out,
            &format!(
                "{left_out} more lines. `context-mode-rs setup --dry-run` shows the state of each file."
            ),
        );
    }
    if report.restart_needed {
        push_line(&mut out, "Restart the agent to apply this.");
    }
    if report.stop_server {
        push_line(&mut out, "This server ends now.");
    }
    out.trim_end().to_owned()
}

pub fn purge(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let chosen = ["session", "source", "project"]
        .into_iter()
        .filter(|f| args.get(f).is_some_and(|v| *v != Value::Bool(false)))
        .count();
    if chosen != 1 {
        return Err(Error::invalid(
            "give exactly one of `session`, `source` and `project`",
        ));
    }
    let mut ctx = call.ctx.clone();
    let (what, name) = if args.flag("project")? {
        (Purge::Project, "this project".to_owned())
    } else if args.get("source").is_some() {
        let source = args
            .filled("source")?
            .ok_or_else(|| Error::invalid("`source` is empty. Send a handle (s12) or a label"))?;
        let (id, _) = call.find(call.store()?.as_ref(), source, None)?;
        let handle = id.to_string();
        let name = if source == handle {
            handle
        } else {
            format!("{handle} {}", line(source, LABEL_MAX))
        };
        (Purge::Source(id), name)
    } else {
        // `true` reads naturally for "this session", so both forms work.
        if args.get("session") != Some(&Value::Bool(true))
            && let Some(id) = args.filled("session")?
        {
            ctx.session = SessionId::new(id);
        }
        if !ctx.session.is_known() {
            return Err(Error::invalid(
                "the agent did not tell us its session id. Send the id as `session`",
            ));
        }
        (
            Purge::Session,
            format!("session {}", line(ctx.session.as_str(), LABEL_MAX)),
        )
    };
    let ctx: &RequestCtx = &ctx;
    let purged = call.store()?.purge(ctx, what)?;
    Ok(ToolReply::text(format!(
        "Deleted from {name}: {} stored texts, {} journal rows, {} policy recordings. Other projects are unchanged.",
        purged.sources, purged.events, purged.recordings
    )))
}
