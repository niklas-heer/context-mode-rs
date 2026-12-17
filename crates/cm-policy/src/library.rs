//! Changing a policy safely: check, activate, roll back, replay, compare, inspect.

use std::fmt::Write as _;
use std::path::Path;

use cm_core::error::Code;
use cm_core::policy::{PostDecision, PreDecision, Recording};
use cm_core::store::StoredRecording;
use cm_core::{Error, Result, text};
use morrow::{
    Host, HostCtx, HostError, HostValue, Program, RecordedCall, RecordedOutcome, ReplayError, Session,
    Transcript,
};
use serde::Serialize;

use crate::decision::{self, RunDecision};
use crate::facts::EXTRACTOR;
use crate::program::{self, DEFAULT_SOURCE, HOST_SOURCE, LIMITS, Policy};
use crate::runner::Runner;
use crate::versions::{DEFAULT, Versions, short};

/// The policy versions below `<home>/policy`. Behind `context-mode-rs policy …`.
pub struct Library {
    versions: Versions,
}

/// Result of replaying or comparing recordings. Serialized for `--json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Impact {
    pub total: u64,
    pub unchanged: u64,
    pub changed: Vec<Changed>,
    /// Recordings that cannot be compared, with the reason.
    pub inconclusive: Vec<(i64, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub recording: i64,
    pub entry: String,
    /// One line that says what the call was.
    pub subject: String,
    pub before: String,
    pub after: String,
    /// The rule or host call where the two runs part.
    pub cause: String,
}

impl Impact {
    /// 0 nothing changed, 1 a decision changed, 2 some recordings are inconclusive and none changed.
    pub fn exit_code(&self) -> u8 {
        match (self.changed.is_empty(), self.inconclusive.is_empty()) {
            (false, _) => 1,
            (true, false) => 2,
            (true, true) => 0,
        }
    }

    fn add(&mut self, recording: &StoredRecording, compared: Compared) {
        self.total += 1;
        match compared {
            Compared::Same => self.unchanged += 1,
            Compared::Changed(changed) => self.changed.push(changed),
            Compared::Unknown(why) => self.inconclusive.push((recording.id, why)),
        }
    }
}

enum Compared {
    Same,
    Changed(Changed),
    Unknown(String),
}

impl Library {
    pub fn new(home: &Path) -> Self {
        Self {
            versions: Versions::new(home),
        }
    }

    /// Source of the built-in policy, as a starting point for `policy init`.
    pub const fn default_source() -> &'static str {
        DEFAULT_SOURCE
    }

    /// Source of the `host` module that every policy imports, for readers and editors.
    pub const fn host_source() -> &'static str {
        HOST_SOURCE
    }

    /// Compile `file` against the host contract and run its tests.
    pub fn check(&self, file: &Path) -> Result<String> {
        let (policy, tests) = checked(file)?;
        let plural = if tests == 1 { "" } else { "s" };
        Ok(format!(
            "{} is valid: {tests} test{plural} passed. Program {}",
            file.display(),
            short(&policy.id)
        ))
    }

    /// Check, store by hash and make active. Returns the hash.
    pub fn activate(&self, file: &Path) -> Result<String> {
        let (policy, _) = checked(file)?;
        self.versions.keep(&policy)?;
        self.versions.switch(&policy.id)?;
        Ok(policy.id)
    }

    /// Make the previous version active. Returns its hash, or `default`.
    pub fn rollback(&self) -> Result<String> {
        let previous = self.versions.pointer("previous")?.ok_or_else(|| {
            Error::new(
                Code::NotFound,
                "there is no previous policy. Activate one with `context-mode-rs policy activate <file>`",
            )
        })?;
        if previous != DEFAULT {
            self.versions.load(&previous)?;
        }
        self.versions.switch(&previous)?;
        Ok(previous)
    }

    /// Run recordings against the program that made them.
    pub fn replay(&self, recordings: &[StoredRecording]) -> Result<Impact> {
        let mut impact = Impact::default();
        for stored in recordings {
            impact.add(stored, self.replay_one(stored));
        }
        Ok(impact)
    }

    fn replay_one(&self, stored: &StoredRecording) -> Compared {
        let recording = &stored.recording;
        let transcript = match Transcript::from_json(&recording.transcript) {
            Ok(transcript) => transcript,
            Err(e) => return Compared::Unknown(unreadable(&e)),
        };
        let program = match self
            .versions
            .recorded_program(&recording.program, &transcript.program_sha256)
        {
            Ok(program) => program,
            Err(e) => return Compared::Unknown(e.message().to_owned()),
        };
        match morrow::replay_transcript(&program, &transcript) {
            Ok(_) => Compared::Same,
            Err(ReplayError::OutcomeMismatch { expected, actual }) => Compared::Changed(Changed {
                recording: stored.id,
                entry: recording.entry.clone(),
                subject: subject(&transcript.args),
                before: expected,
                after: actual,
                cause: "outcome".to_owned(),
            }),
            Err(other) => Compared::Unknown(other.to_string()),
        }
    }

    /// Run recordings against `file`. Calls no tool and changes nothing.
    pub fn impact(&self, file: &Path, recordings: &[StoredRecording]) -> Result<Impact> {
        let policy = compiled(file)?;
        let mut session = Session::new(policy.program.clone());
        let mut impact = Impact::default();
        for stored in recordings {
            impact.add(stored, compare(&mut session, stored));
        }
        // Calls with the same cause stand together.
        impact
            .changed
            .sort_by(|a, b| (&a.cause, a.recording).cmp(&(&b.cause, b.recording)));
        Ok(impact)
    }

    /// One recording for people: input, host calls, decision, rule, fuel.
    pub fn inspect(&self, stored: &StoredRecording) -> Result<String> {
        let recording = &stored.recording;
        let transcript =
            Transcript::from_json(&recording.transcript).map_err(|e| Error::invalid(unreadable(&e)))?;
        let program = self
            .versions
            .recorded_program(&recording.program, &transcript.program_sha256)
            .ok();
        let show = |value: &HostValue| {
            let named = program
                .as_ref()
                .and_then(|p| morrow::mr_value_literal(value, &p.types).ok());
            named.unwrap_or_else(|| value.format_canonical())
        };
        let mut out = String::new();
        let _ = writeln!(
            out,
            "recording  {} ({}, {})",
            stored.id, recording.entry, stored.agent
        );
        let _ = writeln!(out, "program    {}", recording.program);
        let _ = writeln!(out, "extractor  {}", recording.extractor);
        let _ = writeln!(
            out,
            "cost       fuel {} of {}, memory {} of {} bytes",
            transcript.stats.fuel_used,
            transcript.limits.fuel,
            transcript.stats.mem_peak,
            transcript.limits.memory_bytes
        );
        for arg in &transcript.args {
            let _ = writeln!(out, "input      {}", show(arg));
        }
        for call in &transcript.calls {
            let args: Vec<String> = call.args.iter().map(show).collect();
            let reply = call.reply.as_ref().map_or_else(|e| format!("error: {e}"), show);
            let _ = writeln!(
                out,
                "host call  {}({}) = {reply}",
                call.extern_name,
                args.join(", ")
            );
        }
        let result = match &transcript.outcome {
            RecordedOutcome::Value(value) => show(value),
            RecordedOutcome::Trap { kind, message } => {
                format!("trap {kind}: {message}. The built-in policy decided")
            }
        };
        let _ = writeln!(out, "result     {result}");
        let decision = Effective::recorded(recording);
        let rule = decision.as_ref().and_then(Effective::rule).unwrap_or("none");
        let shown = decision
            .as_ref()
            .map_or_else(|| recording.effective.clone(), Effective::describe);
        let _ = writeln!(out, "rule       {rule}");
        let _ = writeln!(out, "decision   {shown}");
        Ok(out)
    }

    /// Remove versions that no recording needs and that are neither active nor previous.
    pub fn prune(&self, used: &[String]) -> Result<usize> {
        let mut needed = used.to_vec();
        for name in ["active", "previous"] {
            needed.extend(self.versions.pointer(name)?);
        }
        self.versions.prune(&needed)
    }
}

/// Compile a file that the user named. Errors start with the file.
fn compiled(file: &Path) -> Result<Policy> {
    Policy::compile(&program::read_source(file)?).map_err(|e| in_file(file, &e))
}

/// All checks before an activation. Gives the number of tests.
fn checked(file: &Path) -> Result<(Policy, usize)> {
    let policy = compiled(file)?;
    let tests = policy.run_tests().map_err(|e| in_file(file, &e))?;
    let mut runner = Runner::new(policy);
    runner.patterns().map_err(|e| in_file(file, &Error::invalid(e)))?;
    Ok((runner.policy, tests))
}

fn in_file(file: &Path, error: &Error) -> Error {
    // A message that starts with line and column makes `file:line:column`, which editors open.
    let gap = if error.message().starts_with(|c: char| c.is_ascii_digit()) {
        ""
    } else {
        " "
    };
    Error::new(error.code, format!("{}:{gap}{}", file.display(), error.message()))
}

fn unreadable(problem: &str) -> String {
    format!("the transcript cannot be read: {problem}")
}

/// What a decision did in the end.
#[derive(PartialEq)]
enum Effective {
    Pre(PreDecision),
    Post(PostDecision),
    Run(RunDecision),
}

impl Effective {
    fn recorded(recording: &Recording) -> Option<Self> {
        match recording.entry.as_str() {
            "pre_tool" => serde_json::from_str(&recording.effective).ok().map(Self::Pre),
            "post_tool" => serde_json::from_str(&recording.effective).ok().map(Self::Post),
            "sandbox" => serde_json::from_str(&recording.effective).ok().map(Self::Run),
            _ => None,
        }
    }

    fn decode(entry: &str, value: &HostValue, args: &[HostValue]) -> Option<Self> {
        match entry {
            "pre_tool" => decision::pre(value).map(Self::Pre),
            "post_tool" => decision::post(value, args).map(Self::Post),
            "sandbox" => decision::sandbox(value, args).map(Self::Run),
            _ => None,
        }
    }

    fn rule(&self) -> Option<&str> {
        match self {
            Self::Pre(PreDecision::Deny { rule, .. } | PreDecision::Ask { rule, .. })
            | Self::Post(PostDecision::Replace { rule, .. }) => Some(rule),
            Self::Pre(PreDecision::Allow)
            | Self::Post(PostDecision::Keep | PostDecision::Store)
            | Self::Run(_) => None,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Pre(PreDecision::Allow) => "allow".to_owned(),
            Self::Pre(PreDecision::Deny { rule, reason }) => format!("deny ({rule}): {reason}"),
            Self::Pre(PreDecision::Ask { rule, reason }) => format!("ask ({rule}): {reason}"),
            Self::Run(RunDecision::Run) => "run".to_owned(),
            Self::Run(RunDecision::Refuse { what, reason }) => format!("refuse the {what}: {reason}"),
            Self::Post(PostDecision::Keep) => "keep".to_owned(),
            Self::Post(PostDecision::Store) => "store".to_owned(),
            Self::Post(PostDecision::Replace { rule, budget }) => {
                format!("replace ({rule}): at most {budget} bytes")
            }
        }
    }
}

/// Run the input of `stored` on another program.
fn compare(session: &mut Session, stored: &StoredRecording) -> Compared {
    let recording = &stored.recording;
    if recording.extractor != EXTRACTOR {
        return Compared::Unknown(format!(
            "its facts come from extractor {}, and this version has extractor {EXTRACTOR}",
            recording.extractor
        ));
    }
    let transcript = match Transcript::from_json(&recording.transcript) {
        Ok(transcript) => transcript,
        Err(e) => return Compared::Unknown(unreadable(&e)),
    };
    let Some(before) = Effective::recorded(recording) else {
        return Compared::Unknown(format!("`{}` runs are not compared", recording.entry));
    };
    let program = session.program().clone();
    let mut host = Answers {
        program: &program,
        calls: &transcript.calls,
        missing: None,
    };
    let outcome = session.call(&mut host, &recording.entry, &transcript.args, LIMITS);
    if let Some(call) = host.missing {
        return Compared::Unknown(format!(
            "the changed policy asks for {call}, which was not recorded"
        ));
    }
    let (after, cause) = match outcome {
        Ok(outcome) => match Effective::decode(&recording.entry, &outcome.value, &transcript.args) {
            Some(after) if after == before => return Compared::Same,
            Some(after) => {
                let cause = after.rule().or_else(|| before.rule()).map(str::to_owned);
                let called = transcript.calls.last().map(|c| c.extern_name.clone());
                (
                    after.describe(),
                    cause.or(called).unwrap_or_else(|| recording.entry.clone()),
                )
            }
            None => (
                "an unknown value. The built-in policy decides".to_owned(),
                "trap".to_owned(),
            ),
        },
        // Both fail, so the built-in policy decides in both cases.
        Err(_) if matches!(transcript.outcome, RecordedOutcome::Trap { .. }) => return Compared::Same,
        Err(e) => (format!("{e}. The built-in policy decides"), "trap".to_owned()),
    };
    Compared::Changed(Changed {
        recording: stored.id,
        entry: recording.entry.clone(),
        subject: subject(&transcript.args),
        before: before.describe(),
        after,
        cause,
    })
}

/// Answers host calls from a recording, in any order.
struct Answers<'a> {
    program: &'a Program,
    calls: &'a [RecordedCall],
    missing: Option<String>,
}

impl Host for Answers<'_> {
    fn call(
        &mut self,
        index: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let name = usize::try_from(index)
            .ok()
            .and_then(|i| self.program.externs.get(i))
            .map_or("", |e| e.qualified_name.as_str());
        let Some(known) = self
            .calls
            .iter()
            .find(|c| c.extern_name == name && c.args == args)
        else {
            let shown: Vec<String> = args.iter().map(HostValue::format_canonical).collect();
            self.missing
                .get_or_insert(format!("{name}({})", shown.join(", ")));
            return Err(HostError::new("not recorded"));
        };
        ctx.charge_fuel(known.host_fuel)
            .map_err(|_| HostError::new("out of fuel"))?;
        known.reply.clone().map_err(HostError::new)
    }
}

/// Tool and main input of a recorded call, for example ``Bash `cat big.log` ``.
fn subject(args: &[HostValue]) -> String {
    let Some(HostValue::Record { fields, .. }) = args.first() else {
        return String::new();
    };
    if let [
        HostValue::String(language),
        commands,
        HostValue::Bool(_),
        HostValue::Bool(_),
    ] = fields.as_slice()
    {
        let input = first_text(commands).map_or_else(String::new, |c| format!(" `{}`", text::prefix(c, 120)));
        return format!("{language}{input}");
    }
    let [_, HostValue::String(tool), call, ..] = fields.as_slice() else {
        return String::new();
    };
    match first_text(call) {
        Some(input) => format!("{tool} `{}`", text::prefix(text::first_line(input), 120)),
        None => tool.clone(),
    }
}

fn first_text(value: &HostValue) -> Option<&str> {
    match value {
        HostValue::String(text) if !text.is_empty() => Some(text),
        HostValue::List(items) => items.iter().find_map(first_text),
        HostValue::Record { fields, .. } | HostValue::Variant { fields, .. } => {
            fields.iter().find_map(first_text)
        }
        _ => None,
    }
}
