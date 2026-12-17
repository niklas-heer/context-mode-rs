//! `setup`, `doctor`, `upgrade` and `uninstall` for people (SU-1, SU-6, SU-7, DR-1).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{BufRead as _, IsTerminal as _};
use std::path::Path;
use std::sync::Arc;

use clap::Args;
use cm_core::consts::NAME;
use cm_core::ops::{Check, Ops as _, OpsReport, Status};
use cm_core::store::Stores;
use cm_core::text::{group_digits, prefix};
use cm_core::{AgentId, Error, Result};
use cm_setup::{FileChange, Found, Plan, Setup};
use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};

use crate::app::App;
use crate::ops::LocalOps;
use crate::out;

/// Longer lines are cut in a diff. They are usually data of the agent.
const DIFF_LINE_MAX: usize = 200;

#[derive(Debug, Args)]
pub struct SetupArgs {
    /// Only these agents, separated by commas
    #[arg(long, value_delimiter = ',')]
    agents: Vec<AgentId>,
    /// Show what would change and write nothing
    #[arg(long)]
    dry_run: bool,
    /// Do not ask
    #[arg(long, short)]
    yes: bool,
    /// Take our entries out
    #[arg(long)]
    remove: bool,
    /// Report as JSON
    #[arg(long)]
    json: bool,
    /// List the agents and whether they are set up
    #[arg(long, conflicts_with_all = ["dry_run", "yes", "remove", "print"])]
    list: bool,
    /// Show the entries for one agent, to add them by hand
    #[arg(long, value_name = "AGENT", conflicts_with_all = ["dry_run", "yes", "remove", "json"])]
    print: Option<AgentId>,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Only this agent. Without it, every agent that is set up
    #[arg(long)]
    agent: Option<AgentId>,
    /// Set a damaged store aside and write our entries again
    #[arg(long)]
    fix: bool,
    #[arg(long)]
    json: bool,
}

/// What happened to one agent.
struct Row {
    agent: AgentId,
    state: &'static str,
    detail: String,
    files: Vec<FileChange>,
    checks: Vec<Check>,
}

impl Row {
    fn new(agent: AgentId, state: &'static str, detail: impl Into<String>) -> Self {
        Self {
            agent,
            state,
            detail: detail.into(),
            files: Vec::new(),
            checks: Vec::new(),
        }
    }

    fn failed(agent: AgentId, e: &Error) -> Self {
        Self::new(agent, "failed", e.message())
    }

    fn to_json(&self) -> Value {
        let file = |f: &FileChange| json!({"path": f.path, "action": f.summary, "diff": diff(f)});
        json!({
            "agent": self.agent,
            "state": self.state,
            "detail": self.detail,
            "files": self.files.iter().map(file).collect::<Vec<_>>(),
            "checks": self.checks,
        })
    }
}

pub fn setup(args: &SetupArgs) -> Result<u8> {
    let setup = App::new()?.setup();
    if let Some(agent) = args.print {
        out::say(&setup.manual(agent)?)?;
        return Ok(0);
    }
    if args.list {
        return list(&setup, args.json);
    }
    let asks = !args.yes && !args.dry_run;
    if asks && (args.json || !std::io::stdin().is_terminal()) {
        out::warn(&format!(
            "error: {NAME} setup asks before it writes, and there is no terminal to ask on. \
             Add --yes to write, or --dry-run to see the changes"
        ));
        return Ok(2);
    }

    let mut rows = Vec::new();
    let mut plans = Vec::new();
    for agent in chosen(&args.agents) {
        match plan(&setup, agent, args) {
            Ok(Ok(plan)) => plans.push((agent, plan)),
            Ok(Err(skipped)) => rows.push(skipped),
            Err(e) => rows.push(Row::failed(agent, &e)),
        }
    }
    if !args.json {
        show(&plans)?;
    }
    let nothing_to_do = plans.iter().all(|(_, plan)| plan.files.is_empty());
    if asks && !nothing_to_do && !confirmed()? {
        out::say("Nothing was written.\n")?;
        return Ok(0);
    }
    for (agent, plan) in plans {
        rows.push(carry_out(&setup, agent, plan, args));
    }
    rows.sort_by_key(|r| r.agent);
    let failed = rows.iter().any(|r| r.state == "failed");
    if args.json {
        let all: Vec<_> = rows.iter().map(Row::to_json).collect();
        out::say(&format!("{}\n", serde_json::to_string_pretty(&all)?))?;
    } else {
        out::say(&summary(&setup, &rows))?;
    }
    Ok(u8::from(failed))
}

fn chosen(agents: &[AgentId]) -> Vec<AgentId> {
    if agents.is_empty() {
        return AgentId::ALL.to_vec();
    }
    agents
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The plan for one agent, or the row of an agent that is skipped (SU-7).
fn plan(setup: &Setup, agent: AgentId, args: &SetupArgs) -> Result<Result<Plan, Row>> {
    if args.remove {
        if setup.is_set_up(agent)? {
            return setup.plan_removal_with(agent, &chosen(&args.agents)).map(Ok);
        }
        return Ok(Err(Row::new(agent, "skipped", "it is not set up")));
    }
    match setup.detect(agent) {
        Found::Installed(_) => setup.plan(agent).map(Ok),
        Found::Missing => Ok(Err(Row::new(agent, "skipped", "it was not found"))),
    }
}

fn carry_out(setup: &Setup, agent: AgentId, shown: Plan, args: &SetupArgs) -> Row {
    let mut row = Row::new(agent, "unchanged", "");
    if args.dry_run {
        if !shown.files.is_empty() {
            row.state = "planned";
        }
        row.files = shown.files;
        return row;
    }
    // Two agents can share a file, so the plan is made again for what the files hold now.
    let plan = match plan(setup, agent, args) {
        Ok(Ok(plan)) => plan,
        Ok(Err(row)) => return row,
        Err(e) => return Row::failed(agent, &e),
    };
    if let Err(e) = setup.apply(&plan) {
        return Row::failed(agent, &e);
    }
    if !plan.files.is_empty() {
        row.state = if args.remove { "removed" } else { "written" };
    } else if args.remove {
        row.state = "removed";
    }
    if !args.remove {
        row.checks = setup.checks(agent);
        let dead = |c: &&Check| c.id == "hook-round-trip" && c.status == Status::Fail;
        // Entries that start a program that does not work are worse than none.
        if let Some(check) = row.checks.iter().find(dead) {
            let detail = match undo(setup, &plan) {
                Ok(()) => format!("{NAME} did not answer: {}. The files were restored", check.detail),
                Err(e) => format!("{NAME} did not answer: {}. {}", check.detail, e.message()),
            };
            return Row::new(agent, "failed", detail);
        }
    }
    row.files = plan.files;
    row
}

fn undo(setup: &Setup, plan: &Plan) -> Result<()> {
    let back = |f: &FileChange| FileChange {
        path: f.path.clone(),
        before: f.after.clone(),
        after: f.before.clone(),
        summary: "restore".to_owned(),
    };
    let plan = Plan {
        agent: plan.agent,
        files: plan.files.iter().map(back).collect(),
    };
    setup.apply(&plan).map(|_| ())
}

fn confirmed() -> Result<bool> {
    out::say("Write these changes? [y/N] ")?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn list(setup: &Setup, json: bool) -> Result<u8> {
    let mut rows = Vec::new();
    for agent in AgentId::ALL {
        let place = match setup.detect(agent) {
            Found::Installed(place) => Some(place),
            Found::Missing => None,
        };
        rows.push((agent, place, setup.is_set_up(agent)));
    }
    let text = if json {
        let row = |(agent, place, ready): &(AgentId, Option<String>, Result<bool>)| {
            json!({
                "agent": agent,
                "found": place,
                "set_up": ready.as_ref().ok(),
                "problem": ready.as_ref().err().map(Error::message),
            })
        };
        serde_json::to_string_pretty(&rows.iter().map(row).collect::<Vec<_>>())? + "\n"
    } else {
        let row = |(agent, place, ready): &(AgentId, Option<String>, Result<bool>)| {
            let state = match ready {
                Ok(true) => "set up",
                Ok(false) => "not set up",
                Err(e) => e.message(),
            };
            format!(
                "{:<12} {:<11} {}\n",
                agent.as_str(),
                state,
                place.as_deref().unwrap_or("not found")
            )
        };
        rows.iter().map(row).collect()
    };
    out::say(&text)?;
    Ok(0)
}

/// The plan as a diff. A file that two agents share appears once.
fn show(plans: &[(AgentId, Plan)]) -> Result<()> {
    let mut shown: BTreeSet<&Path> = BTreeSet::new();
    for (agent, plan) in plans {
        for file in &plan.files {
            if shown.insert(&file.path) {
                out::say(&format!(
                    "{agent}: {} {}\n{}\n",
                    file.summary,
                    file.path.display(),
                    diff(file)
                ))?;
            }
        }
    }
    Ok(())
}

/// Only the changed lines. The lines around them can hold secrets of other programs.
fn diff(file: &FileChange) -> String {
    let before = file.before.as_deref().unwrap_or_default();
    let after = file.after.as_deref().unwrap_or_default();
    if file.path.extension().is_some_and(|e| e == "js") {
        let size = |text: &str| group_digits(text.len() as u64);
        return format!(
            "  generated JavaScript, {} B -> {} B\n",
            size(before),
            size(after)
        );
    }
    let mut text = String::new();
    for change in TextDiff::from_lines(before, after).iter_all_changes() {
        let (sign, line) = match change.tag() {
            ChangeTag::Equal => continue,
            ChangeTag::Delete => ('-', change.old_index()),
            ChangeTag::Insert => ('+', change.new_index()),
        };
        let full = change.value().trim_end_matches(['\r', '\n']);
        let cut = prefix(full, DIFF_LINE_MAX);
        let dots = if cut.len() < full.len() { " …" } else { "" };
        let _ = writeln!(text, "{sign}{:>5} {cut}{dots}", line.map_or(0, |n| n + 1));
    }
    text
}

fn summary(setup: &Setup, rows: &[Row]) -> String {
    let mut text = String::new();
    for row in rows {
        let detail = match row.state {
            "written" => setup.next_steps(row.agent),
            _ => &row.detail,
        };
        text += format!("{:<12} {:<10} {detail}", row.agent.as_str(), row.state).trim_end();
        text.push('\n');
        for check in row.checks.iter().filter(|c| c.status != Status::Pass) {
            text += &check_line(check);
        }
    }
    text
}

fn check_line(check: &Check) -> String {
    let status = match check.status {
        Status::Pass => "PASS",
        Status::Warn => "WARN",
        Status::Fail => "FAIL",
    };
    let mut text = format!("{status}  {:<20} {}\n", check.id, check.detail);
    if let Some(fix) = &check.fix {
        let _ = writeln!(text, "      Fix: {fix}");
    }
    text
}

pub fn doctor(args: &DoctorArgs) -> Result<u8> {
    let app = App::new()?;
    let ops = app.ops(Arc::clone(&app.stores) as Arc<dyn Stores>);
    let ctx = app.request(args.agent.unwrap_or(AgentId::ClaudeCode))?;
    let agents = args.agent.map_or_else(|| ops.agents_set_up(), |a| vec![a]);
    if args.fix {
        fix(&ops, &ctx.project, &agents)?;
    }
    let (common, health) = ops.common(&ctx);
    let mut groups = vec![(None, common)];
    for agent in &agents {
        groups.push((Some(*agent), ops.agent(*agent, health.as_ref(), ctx.now_ms)));
    }
    if agents.is_empty() {
        let none = Check::fail("host-config", "no agent is set up", format!("Run `{NAME} setup`"));
        groups.push((None, vec![none]));
    }
    let failed = groups
        .iter()
        .any(|(_, rows)| rows.iter().any(|c| c.status == Status::Fail));
    if args.json {
        let rows: Vec<_> = groups
            .iter()
            .flat_map(|(agent, rows)| rows.iter().map(move |c| (agent, c)))
            .map(|(agent, c)| {
                json!({"agent": agent, "id": c.id, "status": c.status, "detail": c.detail, "fix": c.fix})
            })
            .collect();
        out::say(&format!("{}\n", serde_json::to_string_pretty(&rows)?))?;
    } else {
        let mut text = String::new();
        for (agent, rows) in &groups {
            if let Some(agent) = agent {
                let _ = writeln!(text, "\n{agent}");
            }
            text.extend(rows.iter().map(check_line));
        }
        out::say(&text)?;
    }
    Ok(u8::from(failed))
}

fn fix(ops: &LocalOps, project: &cm_core::project::Project, agents: &[AgentId]) -> Result<()> {
    if project.db_path().exists()
        && let Some(path) = cm_store::set_aside_corrupt(project)?
    {
        out::warn(&format!("The damaged store is now {}", path.display()));
    }
    for agent in agents {
        let report = ops.upgrade_agents(&[*agent])?;
        for change in report.changes {
            out::warn(&format!("{}: {}", change.action, change.target));
        }
    }
    Ok(())
}

pub fn upgrade(agents: Vec<AgentId>) -> Result<u8> {
    let app = App::new()?;
    let ops = app.ops(Arc::clone(&app.stores) as Arc<dyn Stores>);
    let agents = if agents.is_empty() {
        ops.agents_set_up()
    } else {
        agents
    };
    print_report(&ops.upgrade_agents(&agents)?)
}

pub fn uninstall(confirm_delete: bool) -> Result<u8> {
    let app = App::new()?;
    let ops = app.ops(Arc::clone(&app.stores) as Arc<dyn Stores>);
    let ctx = app.request(AgentId::ClaudeCode)?;
    print_report(&ops.uninstall(&ctx, confirm_delete)?)
}

fn print_report(report: &OpsReport) -> Result<u8> {
    let mut text = String::new();
    for change in &report.changes {
        let _ = writeln!(text, "{}: {}", change.action, change.target);
    }
    if report.changes.is_empty() {
        text += "Nothing had to change.\n";
    }
    for note in &report.notes {
        let _ = writeln!(text, "{note}");
    }
    out::say(&text)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use cm_core::adapter::Env;

    use super::*;

    #[test]
    fn entries_for_a_binary_that_does_not_answer_are_taken_back() {
        // SU-1
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let binary = home.join(NAME);
        std::fs::write(&binary, "#!/bin/sh\nexit 9\n").unwrap();
        std::fs::set_permissions(&binary, PermissionsExt::from_mode(0o755)).unwrap();
        let settings = home.join(".claude/settings.json");
        std::fs::create_dir(home.join(".claude")).unwrap();
        std::fs::write(&settings, "{ }").unwrap();
        let setup = Setup {
            env: Env {
                home: home.clone(),
                ..Env::default()
            },
            binary,
            home: home.join("data"),
        };
        let args = SetupArgs {
            agents: Vec::new(),
            dry_run: false,
            yes: true,
            remove: false,
            json: false,
            list: false,
            print: None,
        };
        let row = carry_out(&setup, AgentId::ClaudeCode, Plan::default(), &args);
        assert_eq!(row.state, "failed");
        assert!(row.detail.contains("were restored"), "{}", row.detail);
        assert_eq!(std::fs::read_to_string(settings).unwrap(), "{ }");
        assert!(!home.join(".claude.json").exists());
    }
}
