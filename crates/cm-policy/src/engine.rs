//! The gate and the policy engine of one process.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cm_core::agent::AgentProfile;
use cm_core::config::Config;
use cm_core::consts::REPLACE_TRIGGER;
use cm_core::error::Code;
use cm_core::event::{Route, ToolCall, ToolKind, ToolOutcome};
use cm_core::exec::{ApprovedExec, ExecRequest, Grant, Language};
use cm_core::policy::{
    Decided, Gate, GateVerdict, PolicyEngine, PolicyStatus, PostContext, PostDecision, PreDecision,
    Recording, Redacted, RuleEffect, UserRule, Weights,
};
use cm_core::{Error, RequestCtx, Result};
use morrow::HostValue;
use serde::Serialize;

use crate::decision::{self, RunDecision};
use crate::facts::{EXTRACTOR, Facts};
use crate::program::Policy;
use crate::rules::Rules;
use crate::runner::{Pattern, Runner};
use crate::shell::{self, Analysis};
use crate::versions::{DEFAULT, Versions};
use crate::{facts, foreign, redact};

/// Reads the user's rules for a request. Called for every check, so a change of the settings counts at once.
pub type RuleSource = Box<dyn Fn(&RequestCtx) -> Result<Vec<UserRule>> + Send + Sync>;

/// Our tools that delete data or change the agent's settings (MC-5b).
const DESTRUCTIVE: [&str; 2] = ["ctx_purge", "ctx_upgrade"];

pub struct Engine {
    config: Arc<Config>,
    config_file: PathBuf,
    rules: RuleSource,
    versions: Versions,
    state: Mutex<State>,
}

/// Programs are loaded on first use, because many hook events need none.
#[derive(Default)]
struct State {
    /// The pointer that `active` was loaded for.
    active_id: Option<String>,
    active: Option<Active>,
    built_in: Option<Runner>,
    problem: Option<String>,
}

struct Active {
    runner: Runner,
    patterns: Arc<Vec<Pattern>>,
}

impl Engine {
    /// Loads the active policy from `<home>/policy`, or the built-in one. Never fails: a broken policy falls back to
    /// the built-in one and shows in [`PolicyEngine::status`].
    pub fn load(home: &Path, config: Arc<Config>, rules: RuleSource) -> Self {
        Self {
            config,
            config_file: home.join("config.toml"),
            rules,
            versions: Versions::new(home),
            state: Mutex::default(),
        }
    }

    /// The state, with the policy that is active now. An activation also reaches a server that already runs.
    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let pointer = self.versions.pointer("active");
        let id = match &pointer {
            Ok(id) => id.clone().filter(|id| id != DEFAULT),
            Err(_) => Some("unknown".to_owned()),
        };
        if state.active_id != id {
            state.active = None;
            state.problem = None;
            let loaded = match (&pointer, &id) {
                (Err(e), _) => Some(Err(e.message().to_owned())),
                (_, Some(id)) => Some(self.load_active(id)),
                (_, None) => None,
            };
            match loaded {
                Some(Ok(active)) => state.active = Some(active),
                Some(Err(problem)) => state.problem = Some(problem),
                None => {}
            }
            state.active_id = id;
        }
        state
    }

    fn load_active(&self, id: &str) -> Result<Active, String> {
        let policy = self.versions.load(id).map_err(|e| e.message().to_owned())?;
        let mut runner = Runner::new(policy);
        let patterns = Arc::new(runner.patterns()?);
        Ok(Active { runner, patterns })
    }

    /// Run `export` with the active policy, and with the built-in one when that fails (PO-4). `None` when both fail.
    fn decide<T: Serialize>(
        &self,
        cwd: &Path,
        record: bool,
        export: &str,
        args: &[HostValue],
        decode: impl Fn(&HostValue) -> Option<T>,
    ) -> Option<Decided<T>> {
        let mut guard = self.state();
        let state = &mut *guard;
        let mut failed = None;
        if let Some(Active { runner, .. }) = &mut state.active {
            let run = runner.run(export, args, cwd, record);
            let recording = self.recording(export, &runner.policy, run.transcript.as_ref());
            match run
                .value
                .and_then(|v| decode(&v).ok_or_else(|| format!("{export} returned an unknown value")))
            {
                Ok(value) => return Some(finish(value, recording)),
                Err(problem) => {
                    let problem = format!("{export}: {problem}");
                    if state.problem.as_ref() != Some(&problem) {
                        self.versions.report_problem(&runner.policy.id, &problem);
                        state.problem = Some(problem);
                    }
                    failed = recording;
                }
            }
        }
        if state.built_in.is_none() {
            state.built_in = Policy::built_in().ok().map(Runner::new);
        }
        let runner = state.built_in.as_mut()?;
        let run = runner.run(export, args, cwd, record);
        let value = decode(&run.value.ok()?)?;
        // The failed run explains more than the run that replaced it.
        let recording = failed.or_else(|| self.recording(export, &runner.policy, run.transcript.as_ref()));
        Some(finish(value, recording))
    }

    fn recording(
        &self,
        entry: &str,
        policy: &Policy,
        transcript: Option<&morrow::Transcript>,
    ) -> Option<Recording> {
        let transcript = transcript?;
        // A recording can be replayed only as long as its program exists. Without a place to write, it is still of
        // use to a reader.
        let _ = self.versions.keep(policy);
        Some(Recording {
            entry: entry.to_owned(),
            program: policy.id.clone(),
            extractor: EXTRACTOR,
            transcript: transcript.to_json(),
            effective: String::new(),
        })
    }

    /// Secrets never reach a policy (HK-12), so every text passes through here first.
    fn facts<T>(&self, build: impl FnOnce(&Facts<'_>) -> T) -> T {
        let patterns = self.patterns();
        let redact = |text: &str| redact_with(text, &patterns).text;
        build(&Facts {
            redact: &redact,
            allow_hosts: &self.config.fetch.allow_hosts,
        })
    }

    fn patterns(&self) -> Arc<Vec<Pattern>> {
        self.state()
            .active
            .as_ref()
            .map(|a| a.patterns.clone())
            .unwrap_or_default()
    }

    /// The user's rules on the original text of a run (EX-11).
    fn check_exec(&self, ctx: &RequestCtx, request: &ExecRequest, shell: Option<&Analysis>) -> Result<()> {
        let rules = (self.rules)(ctx).map_err(|e| {
            denied(format!(
                "the rules of {} cannot be read, so nothing runs. Repair its settings file: {}",
                ctx.agent,
                e.message()
            ))
        })?;
        let checks = Rules::new(&rules, &ctx.project.cwd);
        let file = request.file.as_deref().map(Path::to_string_lossy);
        let found = file.and_then(|f| checks.check_read(&f)).or_else(|| match shell {
            Some(shell) => checks.check_shell(&request.code, shell),
            None => foreign::shell_commands(request.language, &request.code)
                .iter()
                .find_map(|c| checks.check_shell(c, &shell::analyze(c)))
                .or_else(|| {
                    let paths = foreign::path_literals(&request.code);
                    paths.iter().find_map(|p| checks.check_mentioned(p))
                }),
        });
        match found {
            None => Ok(()),
            Some(found) if found.rule.effect == RuleEffect::Ask => Err(denied(format!(
                "{}. A ctx tool cannot ask, so use your own shell tool",
                found.reason(|text| self.redact(text).text)
            ))),
            Some(found) => Err(denied(found.reason(|text| self.redact(text).text))),
        }
    }

    /// Network and write access that the user's config does not allow is refused and never dropped (SB-5).
    fn check_access(&self, request: &ExecRequest) -> Result<()> {
        let config = &self.config.sandbox;
        let wanted = [
            (request.network, config.allow_network, "network", "allow_network"),
            (request.write, config.allow_write, "write", "allow_write"),
        ];
        match wanted.into_iter().find(|(asked, allowed, ..)| *asked && !allowed) {
            None => Ok(()),
            Some((_, _, access, switch)) => Err(denied(format!(
                "{access} access is off. The user can set `sandbox.{switch} = true` in {}",
                self.config_file.display()
            ))),
        }
    }

    fn analysis(call: &ToolCall) -> Option<Analysis> {
        match &call.kind {
            ToolKind::Shell { command, .. } => Some(shell::analyze(command)),
            _ => None,
        }
    }
}

fn denied(message: String) -> Error {
    Error::new(Code::Denied, message)
}

fn redact_with(text: &str, patterns: &[Pattern]) -> Redacted {
    let mut out = redact::redact(text);
    for pattern in patterns {
        if let Some((text, hits)) = pattern.apply(&out.text) {
            out.text = text;
            out.hits += hits;
        }
    }
    out
}

/// Exactly what was asked for, or nothing.
fn grant(request: ExecRequest, decision: RunDecision) -> Result<ApprovedExec> {
    if let RunDecision::Refuse { what, reason } = decision {
        let why = if reason.is_empty() {
            "Change the policy, or ask for less"
        } else {
            &reason
        };
        return Err(denied(format!("the active policy refuses this {what}: {why}")));
    }
    let grant = Grant {
        network: request.network,
        write: request.write,
    };
    Ok(ApprovedExec::from_gate(request, grant))
}

fn finish<T: Serialize>(value: T, recording: Option<Recording>) -> Decided<T> {
    let recording = recording.map(|r| Recording {
        effective: serde_json::to_string(&value).unwrap_or_default(),
        ..r
    });
    Decided { value, recording }
}

impl Gate for Engine {
    fn check_call(&self, ctx: &RequestCtx, call: &ToolCall) -> Result<GateVerdict> {
        let rules = (self.rules)(ctx)?;
        if rules.is_empty() {
            return Ok(GateVerdict::Pass);
        }
        let shell = Self::analysis(call);
        let checks = Rules::new(&rules, &ctx.project.cwd);
        Ok(match checks.check_call(call, shell.as_ref()) {
            None => GateVerdict::Pass,
            Some(found) => {
                let reason = found.reason(|text| self.redact(text).text);
                match found.rule.effect {
                    RuleEffect::Deny => GateVerdict::Deny { reason },
                    RuleEffect::Ask => GateVerdict::Ask { reason },
                }
            }
        })
    }

    fn approve_exec(&self, ctx: &RequestCtx, request: ExecRequest) -> Decided<Result<ApprovedExec>> {
        let is_shell = matches!(request.language, Language::Shell | Language::Powershell);
        let shell = is_shell.then(|| shell::analyze(&request.code));
        let floor = self
            .check_exec(ctx, &request, shell.as_ref())
            .and_then(|()| self.check_access(&request));
        if let Err(refused) = floor {
            return Decided::unrecorded(Err(refused));
        }
        let args = self.facts(|facts| {
            let commands = shell
                .as_ref()
                .map_or_else(|| HostValue::List(Vec::new()), |s| facts.commands(s));
            [facts::sandbox(
                request.language.as_str(),
                commands,
                request.network,
                request.write,
            )]
        });
        let record = self.config.policy.record;
        let Some(wanted) = self.decide(&ctx.project.cwd, record, "sandbox", &args, |v| {
            decision::sandbox(v, &args)
        }) else {
            return Decided::unrecorded(Err(denied(
                "no policy could decide about this run. Run `context-mode-rs doctor`".to_owned(),
            )));
        };
        Decided {
            value: grant(request, wanted.value),
            recording: wanted.recording,
        }
    }

    fn redact(&self, text: &str) -> Redacted {
        redact_with(text, &self.patterns())
    }
}

impl PolicyEngine for Engine {
    fn pre_tool(
        &self,
        ctx: &RequestCtx,
        agent: &AgentProfile,
        route: Route,
        call: &ToolCall,
    ) -> Decided<PreDecision> {
        match &call.kind {
            ToolKind::Question => return Decided::unrecorded(PreDecision::Allow),
            // Our other tools have nothing to route.
            ToolKind::Own { tool } if !DESTRUCTIVE.contains(&tool.as_str()) => {
                return Decided::unrecorded(PreDecision::Allow);
            }
            _ => {}
        }
        let shell = Self::analysis(call);
        let args = [self.facts(|f| f.pre(agent, route, call, shell.as_ref()))];
        self.decide(
            &ctx.project.cwd,
            self.config.policy.record,
            "pre_tool",
            &args,
            decision::pre,
        )
        .unwrap_or_else(|| Decided::unrecorded(PreDecision::Allow))
    }

    fn post_tool(
        &self,
        ctx: &RequestCtx,
        agent: &AgentProfile,
        call: &ToolCall,
        result: &ToolOutcome,
        post: PostContext,
    ) -> Decided<PostDecision> {
        if matches!(call.kind, ToolKind::Own { .. }) {
            return Decided::unrecorded(PostDecision::Keep);
        }
        let shell = Self::analysis(call);
        let args = [self.facts(|f| f.post(agent, call, shell.as_ref(), result, post))];
        self.decide(
            &ctx.project.cwd,
            self.config.policy.record,
            "post_tool",
            &args,
            |v| decision::post(v, &args),
        )
        .unwrap_or_else(|| {
            let large = result.text.len() > REPLACE_TRIGGER;
            Decided::unrecorded(if large {
                PostDecision::Store
            } else {
                PostDecision::Keep
            })
        })
    }

    fn weights(&self) -> Weights {
        self.decide(Path::new("/"), false, "weights", &[], decision::weights)
            .map_or_else(Weights::default, |d| d.value)
    }

    fn status(&self) -> PolicyStatus {
        let state = self.state();
        let active = state.active_id.clone().unwrap_or_else(|| DEFAULT.to_owned());
        // Hooks are short processes, so a failure there is known only from the file.
        let problem = state.problem.clone().or_else(|| self.versions.problem(&active));
        PolicyStatus { active, problem }
    }
}
