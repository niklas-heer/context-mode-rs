//! Writes and removes our entries in agent configuration, and checks an installation.

mod agents;
mod checks;
mod entry;
mod files;
mod json;
mod manual;
mod originals;
mod probe;
mod shims;
mod toml;
mod tools;

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::consts::{HOME_ENV, NAME};
use cm_core::error::Code;
use cm_core::ops::{Change, Check};
use cm_core::{AgentId, Error, Result};

use crate::agents::{Content, Dirs, Target};
use crate::originals::{Original, Originals};

pub struct Setup {
    pub env: Env,
    /// Absolute path written into every entry.
    pub binary: PathBuf,
    /// Our data directory. Holds the backup used by `remove`.
    pub home: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// With the place that proves it.
    Installed(String),
    Missing,
}

/// One file before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    /// `None` when the file does not exist.
    pub before: Option<String>,
    /// `None` to delete it.
    pub after: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub agent: Option<AgentId>,
    /// Empty when everything is in place.
    pub files: Vec<FileChange>,
}

impl Setup {
    pub fn detect(&self, agent: AgentId) -> Found {
        let (programs, places) = self.evidence(agent);
        let path = self.env.var("PATH").unwrap_or_default();
        let on_path = std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .flat_map(|dir| programs.iter().map(move |p| dir.join(p)))
            .find(|p| p.is_file());
        on_path
            .or_else(|| places.into_iter().find(|p| p.exists()))
            .map_or(Found::Missing, |p| Found::Installed(p.display().to_string()))
    }

    /// Program names, and files that only the agent itself creates.
    fn evidence(&self, agent: AgentId) -> (&'static [&'static str], Vec<PathBuf>) {
        let dirs = Dirs(&self.env);
        match agent {
            AgentId::ClaudeCode => (&["claude"], vec![dirs.claude(), dirs.claude_state()]),
            AgentId::Codex => (&["codex"], vec![dirs.codex()]),
            AgentId::Gemini => (&["gemini"], vec![dirs.gemini()]),
            AgentId::Qwen => (&["qwen"], vec![dirs.qwen()]),
            // Setting up VS Code creates `~/.copilot`, so the directory itself proves nothing.
            AgentId::CopilotCli => (
                &["copilot"],
                ["config.json", "settings.json", "session-state"]
                    .map(|f| dirs.copilot().join(f))
                    .to_vec(),
            ),
            AgentId::VsCode => (&["code"], vec![dirs.vscode()]),
            AgentId::Kiro => (&["kiro", "kiro-cli"], vec![dirs.kiro()]),
            AgentId::ZCode => (&["zcode"], vec![dirs.zcode()]),
            AgentId::Pi => (&["pi"], vec![dirs.pi()]),
            AgentId::Omp => (&["omp"], vec![dirs.omp()]),
            AgentId::OpenCode => (&["opencode"], vec![dirs.opencode()]),
        }
    }

    /// What `setup` would change. Fails on a file that does not parse. Writes nothing.
    pub fn plan(&self, agent: AgentId) -> Result<Plan> {
        let originals = Originals::load(&self.home)?;
        let mut files = Vec::new();
        for target in self.targets(agent)? {
            let before = files::read(&target.path)?;
            let after = with_ours(&target, before.as_deref())?;
            if before.as_deref() != Some(&after) {
                files.extend(edited_copy(&target, before.as_deref(), &originals)?);
                let summary = if before.is_none() { "create" } else { "update" };
                files.push(FileChange {
                    path: target.path,
                    before,
                    after: Some(after),
                    summary: summary.to_owned(),
                });
            }
        }
        Ok(Plan {
            agent: Some(agent),
            files,
        })
    }

    pub fn plan_removal(&self, agent: AgentId) -> Result<Plan> {
        self.plan_removal_with(agent, &[])
    }

    /// Like [`Self::plan_removal`], when the agents in `also` are removed in the same run. A file that two agents
    /// share stays until neither needs it.
    pub fn plan_removal_with(&self, agent: AgentId, also: &[AgentId]) -> Result<Plan> {
        let originals = Originals::load(&self.home)?;
        let mut files = Vec::new();
        for target in self.targets(agent)? {
            if let Some(other) = target.shared_with.filter(|o| !also.contains(o))
                && self.is_set_up(other)?
            {
                continue;
            }
            let Some(before) = files::read(&target.path)? else {
                continue;
            };
            let rest = match without_ours(&target, &before, &originals)? {
                Rest::Untouched => continue,
                Rest::Nothing => None,
                Rest::Text(text) => Some(text),
            };
            files.extend(edited_copy(&target, Some(&before), &originals)?);
            let original = original_of(&target, &before, &originals);
            let after = original.map_or(rest, |o| o.before.clone());
            let summary = match (&original, &after) {
                (_, None) => "delete",
                (Some(_), _) => "restore the original",
                (None, _) => "remove our entries",
            };
            files.push(FileChange {
                path: target.path,
                before: Some(before),
                after,
                summary: summary.to_owned(),
            });
        }
        Ok(Plan {
            agent: Some(agent),
            files,
        })
    }

    /// Whether the agent has an entry of ours in a file that it does not share.
    pub fn is_set_up(&self, agent: AgentId) -> Result<bool> {
        let originals = Originals::load(&self.home)?;
        for target in self.targets(agent)? {
            if target.shared_with.is_none()
                && let Some(text) = files::read(&target.path)?
                && without_ours(&target, &text, &originals)? != Rest::Untouched
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Write, verify, and restore every file byte for byte if a step fails (SU-1, SU-4).
    pub fn apply(&self, plan: &Plan) -> Result<Vec<Change>> {
        let Some(agent) = plan.agent.filter(|_| !plan.files.is_empty()) else {
            return Ok(Vec::new());
        };
        let targets = self.targets(agent)?;
        let _lock = files::lock(&self.home.join("setup"))?;
        let store = Originals::path(&self.home);
        let stored = files::read(&store)?;
        let mut originals = Originals::load(&self.home)?;
        for change in &plan.files {
            if let Some(target) = targets.iter().find(|t| t.path == change.path) {
                remember(&mut originals, target, change)?;
            }
        }
        let mut changes = files::Changes::default();
        let remembered = originals.to_text()?;
        if remembered != stored {
            changes.write(&store, stored.as_deref(), remembered.as_deref())?;
        }
        for change in &plan.files {
            changes.write(&change.path, change.before.as_deref(), change.after.as_deref())?;
        }
        changes.keep();
        Ok(plan
            .files
            .iter()
            .map(|c| Change {
                target: c.path.display().to_string(),
                action: c.summary.clone(),
            })
            .collect())
    }

    /// Text for `setup --print`, for people who edit their own files.
    pub fn manual(&self, agent: AgentId) -> Result<String> {
        manual::text(agent, &self.targets(agent)?)
    }

    /// What the user still has to do after setup.
    pub fn next_steps(&self, agent: AgentId) -> &'static str {
        manual::next_steps(agent)
    }

    /// Doctor rows about one agent: entry, hooks, round trip, double registration.
    pub fn checks(&self, agent: AgentId) -> Vec<Check> {
        checks::run(self, agent)
    }

    /// Entries that name a data directory keep it when the variable is not set now, so that an upgrade does not leave
    /// the stored data behind (SU-9).
    fn targets(&self, agent: AgentId) -> Result<Vec<Target>> {
        let targets = agents::targets(&self.env, &self.binary, agent)?;
        if self.env.var(HOME_ENV).is_some() {
            return Ok(targets);
        }
        let Some(home) = checks::home_of(&targets) else {
            return Ok(targets);
        };
        let mut env = self.env.clone();
        env.vars.insert(HOME_ENV.to_owned(), home);
        agents::targets(&env, &self.binary, agent)
    }
}

/// Keep the text that the file had without us, as long as it has entries of ours.
fn remember(originals: &mut Originals, target: &Target, change: &FileChange) -> Result<()> {
    let written = match &change.after {
        // Only the text itself counts here, because a removal writes the user's own plugin back.
        Some(after) if without_ours(target, after, &Originals::default())? != Rest::Untouched => after,
        _ => {
            originals.forget(&change.path);
            return Ok(());
        }
    };
    let without = match &change.before {
        None => None,
        Some(before) => match original_of(target, before, originals) {
            Some(original) => original.before.clone(),
            None => match without_ours(target, before, originals)? {
                Rest::Untouched => Some(before.clone()),
                Rest::Nothing => None,
                Rest::Text(text) => Some(text),
            },
        },
    };
    originals.set(&change.path, without.as_deref(), written);
    Ok(())
}

/// What the file held before us. A plugin file is ours as a whole, so that holds also after an edit of it. The edited
/// text goes into its own copy.
fn original_of<'a>(target: &Target, text: &str, originals: &'a Originals) -> Option<&'a Original> {
    match &target.content {
        Content::Text(_) => originals.any(&target.path),
        _ => originals.get(&target.path, text),
    }
}

/// Whether a plugin file comes from us. An edit may have changed its first line.
fn is_our_plugin(target: &Target, text: &str, originals: &Originals) -> bool {
    text.starts_with(shims::HEADER) || originals.any(&target.path).is_some()
}

/// A plugin file is ours as a whole, so an edit by the user would go with it. Keep such a file under a name that no
/// agent loads.
fn edited_copy(target: &Target, text: Option<&str>, originals: &Originals) -> Result<Option<FileChange>> {
    let Some(text) = text.filter(|t| is_our_plugin(target, t, originals)) else {
        return Ok(None);
    };
    let unchanged = match &target.content {
        Content::Text(ours) => text == ours || originals.get(&target.path, text).is_some(),
        _ => true,
    };
    if unchanged {
        return Ok(None);
    }
    for number in 1..100 {
        let mut name = target.path.clone().into_os_string();
        name.push(if number == 1 {
            ".edited".to_owned()
        } else {
            format!(".edited-{number}")
        });
        let path = PathBuf::from(name);
        match files::read(&path)? {
            Some(kept) if kept == text => return Ok(None),
            Some(_) => {}
            None => {
                return Ok(Some(FileChange {
                    path,
                    before: None,
                    after: Some(text.to_owned()),
                    summary: "keep a copy of your edited plugin".to_owned(),
                }));
            }
        }
    }
    Err(Error::invalid(format!(
        "{} has too many `.edited` copies. Delete the old ones",
        target.path.display()
    )))
}

/// The file with our entries in place.
fn with_ours(target: &Target, text: Option<&str>) -> Result<String> {
    let old = text.unwrap_or_default();
    match &target.content {
        Content::Json(parts) => json::add(old, parts),
        Content::Toml { table, entry } => toml::add(old, table, NAME, entry),
        Content::Text(text) => Ok(text.clone()),
    }
    .map_err(|e| in_file(&target.path, &e))
}

/// A file after our entries were taken out.
#[derive(Debug, PartialEq, Eq)]
enum Rest {
    /// It had none.
    Untouched,
    /// Nothing else was in it, so it can go.
    Nothing,
    Text(String),
}

fn without_ours(target: &Target, text: &str, originals: &Originals) -> Result<Rest> {
    let rest = match &target.content {
        Content::Json(parts) => json::remove(text, parts),
        Content::Toml { table, .. } => toml::remove(text, table, NAME),
        Content::Text(_) if is_our_plugin(target, text, originals) => return Ok(Rest::Nothing),
        Content::Text(_) => return Ok(Rest::Untouched),
    }
    .map_err(|e| in_file(&target.path, &e))?;
    Ok(match rest {
        None => Rest::Untouched,
        Some(rest) if target.owned && rest.trim() == "{}" => Rest::Nothing,
        Some(rest) => Rest::Text(rest),
    })
}

fn in_file(path: &Path, e: &Error) -> Error {
    let code = if e.code == Code::Internal {
        e.code
    } else {
        Code::InvalidArgs
    };
    Error::new(
        code,
        format!("{}: {}. Nothing was written", path.display(), e.message()),
    )
}
