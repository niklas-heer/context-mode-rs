//! Doctor, upgrade and uninstall (DR-1 to DR-3, UP-1, UP-2).

use std::sync::{Arc, LazyLock};

use cm_core::consts::NAME;
use cm_core::error::Code;
use cm_core::exec::{Language, Runner};
use cm_core::ops::{Check, Ops, OpsReport};
use cm_core::policy::PolicyEngine;
use cm_core::store::{Health, Stores};
use cm_core::{AgentId, Error, RequestCtx, Result};
use cm_setup::Setup;

pub struct LocalOps {
    pub setup: LazyLock<Setup, Box<dyn FnOnce() -> Setup + Send>>,
    pub config_problem: Option<Error>,
    pub stores: Arc<dyn Stores>,
    pub policy: Arc<dyn PolicyEngine>,
    pub runner: Arc<dyn Runner>,
}

impl Ops for LocalOps {
    fn doctor(&self, ctx: &RequestCtx) -> Vec<Check> {
        let (mut rows, health) = self.common(ctx);
        rows.extend(self.agent(ctx.agent, health.as_ref(), ctx.now_ms));
        rows
    }

    fn upgrade(&self, ctx: &RequestCtx) -> Result<OpsReport> {
        self.upgrade_agents(&[ctx.agent])
    }

    fn uninstall(&self, _ctx: &RequestCtx, delete_data: bool) -> Result<OpsReport> {
        let mut report = OpsReport {
            changes: Vec::new(),
            notes: Vec::new(),
            restart_needed: true,
            stop_server: true,
        };
        for agent in AgentId::ALL {
            let removed = self
                .setup
                .plan_removal_with(agent, &AgentId::ALL)
                .and_then(|plan| self.setup.apply(&plan));
            match removed {
                Ok(changes) => report.changes.extend(changes),
                Err(e) => report.notes.push(format!("{agent}: {}", e.message())),
            }
        }
        if delete_data {
            // The user's own `config.toml` stays.
            for name in ["projects", "policy", "setup"] {
                let dir = self.setup.home.join(name);
                if dir.exists() {
                    std::fs::remove_dir_all(&dir)?;
                    report.changes.push(cm_core::ops::Change {
                        target: dir.display().to_string(),
                        action: "delete".to_owned(),
                    });
                }
            }
            // Works only when the directory is empty.
            let _ = std::fs::remove_dir(&self.setup.home);
        } else if self.setup.home.exists() {
            report.notes.push(format!(
                "The stored data is still in {}",
                self.setup.home.display()
            ));
        }
        report
            .notes
            .push(format!("The program itself is {}", self.setup.binary.display()));
        Ok(report)
    }
}

impl LocalOps {
    /// Write our entries again for the agents that have them (UP-1).
    pub fn upgrade_agents(&self, agents: &[AgentId]) -> Result<OpsReport> {
        let mut changes = Vec::new();
        let mut notes = Vec::new();
        for &agent in agents {
            if !self.setup.is_set_up(agent)? {
                notes.push(format!(
                    "{agent} is not set up. Run `{NAME} setup --agents {agent}`"
                ));
                continue;
            }
            let plan = self.setup.plan(agent)?;
            if !plan.files.is_empty() {
                notes.push(self.setup.next_steps(agent).to_owned());
            }
            changes.extend(self.setup.apply(&plan)?);
        }
        notes.push(format!(
            "This is version {}. To update, replace {} with a newer build and run `{NAME} upgrade` again",
            env!("CARGO_PKG_VERSION"),
            self.setup.binary.display()
        ));
        Ok(OpsReport {
            restart_needed: !changes.is_empty(),
            changes,
            notes,
            stop_server: false,
        })
    }

    pub fn agents_set_up(&self) -> Vec<AgentId> {
        let set_up = |a: &AgentId| self.setup.is_set_up(*a).unwrap_or(true);
        AgentId::ALL.into_iter().filter(set_up).collect()
    }

    /// Rows that do not depend on the agent, and the state of the store when there is one.
    pub fn common(&self, ctx: &RequestCtx) -> (Vec<Check>, Option<Health>) {
        let mut rows = vec![
            Check::pass("version", env!("CARGO_PKG_VERSION")),
            self.config_row(),
            self.sandbox_row(ctx),
            self.runtimes_row(),
            self.policy_row(),
            Check::pass(
                "project",
                format!("{} in {}", ctx.project.key, ctx.project.worktree.display()),
            ),
        ];
        let (store_rows, health) = self.store_rows(ctx);
        rows.extend(store_rows);
        (rows, health)
    }

    /// Rows about one agent.
    pub fn agent(&self, agent: AgentId, health: Option<&Health>, now_ms: i64) -> Vec<Check> {
        let mut rows = self.setup.checks(agent);
        let seen = health.and_then(|h| h.last_hook.iter().find(|(id, _)| id == agent.as_str()));
        rows.push(match seen {
            Some((_, at)) => Check::pass("hook-seen", format!("{} ago", ago(now_ms - at))),
            None => Check::warn("hook-seen", "no hook of this agent has run in this project yet"),
        });
        rows
    }

    fn config_row(&self) -> Check {
        match &self.config_problem {
            Some(e) => Check::fail(
                "config",
                format!("{}. The strict defaults are in force", e.message()),
                "Repair that line",
            ),
            None => Check::pass(
                "config",
                self.setup.home.join("config.toml").display().to_string(),
            ),
        }
    }

    fn sandbox_row(&self, ctx: &RequestCtx) -> Check {
        let status = self.runner.probe(ctx);
        let mut text = status.tier.map_or("none", |t| t.as_str()).to_owned();
        for (name, value) in &status.details {
            text = format!("{text}, {name}: {value}");
        }
        match (status.tier, status.problem) {
            (Some(_), None) => Check::pass("sandbox", text),
            (Some(_), Some(problem)) => Check::warn("sandbox", format!("{text}. {problem}")),
            (None, problem) => Check::fail(
                "sandbox",
                problem.unwrap_or_else(|| "no isolation is available".to_owned()),
                "Install bubblewrap",
            ),
        }
    }

    fn runtimes_row(&self) -> Check {
        let (found, missing): (Vec<_>, Vec<_>) = Language::ALL
            .into_iter()
            .filter(|l| *l != Language::Morrow)
            .partition(|l| self.runner.runtime(*l).is_some());
        let names = |list: &[Language]| list.iter().map(|l| l.as_str()).collect::<Vec<_>>().join(", ");
        if found.contains(&Language::Shell) {
            let rest = if missing.is_empty() {
                String::new()
            } else {
                format!(". Not installed: {}", names(&missing))
            };
            Check::pass("runtimes", names(&found) + &rest)
        } else {
            Check::fail("runtimes", "no shell was found", "Install bash or sh on PATH")
        }
    }

    fn policy_row(&self) -> Check {
        let status = self.policy.status();
        match status.problem {
            None => Check::pass("policy", status.active),
            Some(problem) => Check {
                fix: Some(format!("Run `{NAME} policy rollback`")),
                ..Check::warn(
                    "policy",
                    format!("{}: {problem}. The built-in policy decides", status.active),
                )
            },
        }
    }

    fn store_rows(&self, ctx: &RequestCtx) -> (Vec<Check>, Option<Health>) {
        const ID: &str = "database";
        let path = ctx.project.db_path();
        if !path.exists() {
            let text = "this project has no store yet. The first hook or tool call creates it";
            return (vec![Check::warn(ID, text)], None);
        }
        let health = self
            .stores
            .open(&ctx.project)
            .and_then(|store| store.health(true));
        let health = match health {
            Ok(health) => health,
            Err(e) => return (vec![Check::fail(ID, e.message(), store_fix(e.code))], None),
        };
        let database = match &health.integrity_problem {
            None => Check::pass(
                ID,
                format!(
                    "integrity check passed, {}, SQLite {}",
                    path.display(),
                    health.sqlite_version
                ),
            ),
            Some(problem) => Check::fail(
                ID,
                format!("integrity check failed: {problem}"),
                store_fix(Code::DbCorrupt),
            ),
        };
        let versions = format!("version {}", health.schema);
        let schema = if health.schema == health.expected_schema {
            Check::pass("schema", versions)
        } else {
            Check::fail(
                "schema",
                format!("{versions}, expected {}", health.expected_schema),
                store_fix(Code::DbNewer),
            )
        };
        let counts = format!(
            "{} sources, {} chunks, {} waiting, {} journal rows, {} B",
            health.sources, health.chunks, health.pending, health.events, health.bytes
        );
        let index = if health.sources == 0 {
            Check::warn("index", counts)
        } else {
            Check::pass("index", counts)
        };
        (vec![database, schema, index], Some(health))
    }
}

fn store_fix(code: Code) -> String {
    match code {
        Code::DbCorrupt => {
            format!("Run `{NAME} doctor --fix`. It renames the file, and the next call makes a new one")
        }
        Code::DbNewer => format!("Update {NAME}"),
        _ => "Check that the file can be read and written, then restart the agent".to_owned(),
    }
}

fn ago(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    match seconds {
        0..=119 => format!("{seconds} s"),
        120..=7_199 => format!("{} min", seconds / 60),
        7_200..=172_799 => format!("{} h", seconds / 3_600),
        _ => format!("{} days", seconds / 86_400),
    }
}
