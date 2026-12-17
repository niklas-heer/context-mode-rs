//! `policy …` (PO-3, PO-6 to PO-8).

use std::fmt::Write as _;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use cm_core::consts::NAME;
use cm_core::error::Code;
use cm_core::store::{StoredRecording, Stores as _};
use cm_core::text::prefix;
use cm_core::{AgentId, Error, Result};
use cm_policy::{Impact, Library};
use serde_json::json;

use crate::app::App;
use crate::out;

/// Exit code of every policy command that fails (PO-6).
pub const FAILED: u8 = 3;

#[derive(Debug, Subcommand)]
pub enum PolicyCommand {
    /// Write the built-in policy to a file, as a start for your own
    Init {
        #[arg(default_value = "policy.mr")]
        file: PathBuf,
    },
    /// Compile a policy and run its tests
    Check { file: PathBuf },
    /// Check a policy and use it from now on
    Activate { file: PathBuf },
    /// Use the previous policy again
    Rollback,
    /// Show which policy is active
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Run the recordings again with the policy that made them
    Replay {
        #[arg(long)]
        json: bool,
    },
    /// Show which recorded decisions a changed policy would change
    Impact {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Show one recording
    Inspect { id: i64 },
    /// List the recordings of this project, newest first
    List {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

pub fn run(command: PolicyCommand) -> Result<u8> {
    let app = App::new()?;
    let library = Library::new(&app.home);
    match command {
        PolicyCommand::Init { file } => {
            create(&file, Library::default_source())?;
            out::say(&format!(
                "Wrote {0}. Change it, then run `{NAME} policy activate {0}`.\n",
                file.display()
            ))?;
        }
        PolicyCommand::Check { file } => {
            let hash = library.check(&file)?;
            out::say(&format!("{} is fine. Its hash is {hash}.\n", file.display()))?;
        }
        PolicyCommand::Activate { file } => {
            let hash = library.activate(&file)?;
            out::say(&format!(
                "Active: {hash}. Later changes to {} do nothing until you activate it again.\n",
                file.display()
            ))?;
        }
        PolicyCommand::Rollback => {
            let hash = library.rollback()?;
            out::say(&format!("Active: {hash}.\n"))?;
        }
        PolicyCommand::Status { json } => {
            let status = app.policy.status();
            let text = if json {
                format!(
                    "{}\n",
                    json!({"active": status.active, "problem": status.problem})
                )
            } else {
                let problem = status.problem.map(|p| format!("Problem: {p}\n"));
                format!("Active: {}\n{}", status.active, problem.unwrap_or_default())
            };
            out::say(&text)?;
        }
        PolicyCommand::Replay { json } => {
            let impact = library.replay(&recordings(&app, everything(&app))?)?;
            return report(&impact, json);
        }
        PolicyCommand::Impact { file, json } => {
            let impact = library.impact(&file, &recordings(&app, everything(&app))?)?;
            return report(&impact, json);
        }
        PolicyCommand::Inspect { id } => {
            let all = recordings(&app, everything(&app))?;
            let found = all.iter().find(|r| r.id == id).ok_or_else(|| {
                let text = format!("there is no recording {id}. `{NAME} policy list` shows them");
                Error::new(Code::NotFound, text)
            })?;
            out::say(&crate::query::with_newline(&library.inspect(found)?))?;
        }
        PolicyCommand::List { json, limit } => list(&recordings(&app, limit)?, json)?,
    }
    Ok(0)
}

/// Never replaces a file, because it may hold the user's policy.
fn create(file: &Path, text: &str) -> Result<()> {
    let at = |e: &std::io::Error| match e.kind() {
        ErrorKind::AlreadyExists => {
            Error::invalid(format!("{} exists already. Name another file", file.display()))
        }
        _ => Error::new(Code::Io, format!("{}: {e}", file.display())),
    };
    let mut new = File::create_new(file).map_err(|e| at(&e))?;
    std::io::Write::write_all(&mut new, text.as_bytes()).map_err(|e| at(&e))
}

fn everything(app: &App) -> usize {
    app.config.policy.keep_runs as usize
}

fn recordings(app: &App, limit: usize) -> Result<Vec<StoredRecording>> {
    let ctx = app.request(AgentId::ClaudeCode)?;
    app.stores.open(&ctx.project)?.recordings(limit)
}

fn report(impact: &Impact, json: bool) -> Result<u8> {
    let mut text = String::new();
    if json {
        text = serde_json::to_string_pretty(impact)? + "\n";
    } else {
        let mut causes: Vec<&str> = Vec::new();
        for change in &impact.changed {
            if !causes.contains(&change.cause.as_str()) {
                causes.push(&change.cause);
            }
        }
        for cause in causes {
            let _ = writeln!(text, "{cause}");
            for c in impact.changed.iter().filter(|c| c.cause == cause) {
                let _ = writeln!(
                    text,
                    "  #{} {} {}\n    {} -> {}",
                    c.recording, c.entry, c.subject, c.before, c.after
                );
            }
        }
        for (id, why) in &impact.inconclusive {
            let _ = writeln!(text, "cannot compare #{id}: {why}");
        }
        let _ = writeln!(
            text,
            "{} recordings: {} unchanged, {} changed, {} cannot be compared",
            impact.total,
            impact.unchanged,
            impact.changed.len(),
            impact.inconclusive.len()
        );
    }
    out::say(&text)?;
    Ok(impact.exit_code())
}

fn list(recordings: &[StoredRecording], json: bool) -> Result<()> {
    let text = if json {
        let rows: Vec<_> = recordings
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "at_ms": r.at_ms,
                    "agent": r.agent,
                    "session": r.session,
                    "entry": r.recording.entry,
                    "program": r.recording.program,
                    "effective": r.recording.effective,
                })
            })
            .collect();
        serde_json::to_string_pretty(&rows)? + "\n"
    } else if recordings.is_empty() {
        "No recordings in this project.\n".to_owned()
    } else {
        let row = |r: &StoredRecording| {
            let rec = &r.recording;
            format!(
                "#{:<6} {:<10} {:<9} {}\n",
                r.id,
                rec.entry,
                prefix(&rec.program, 8),
                prefix(&rec.effective, 120)
            )
        };
        recordings.iter().map(row).collect()
    };
    out::say(&text)
}
