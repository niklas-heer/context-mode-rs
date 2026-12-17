//! One policy in a session that runs it many times.

use std::path::{Path, PathBuf};

use morrow::{Host, HostCtx, HostError, HostValue, Session, Transcript};
use regex::Regex;

use crate::decision;
use crate::program::{LIMITS, Policy};

/// Answers `file_size`, the only host function. [`Policy::compile`] refuses a policy that declares another one.
struct Files<'a> {
    cwd: &'a Path,
}

impl Host for Files<'_> {
    fn call(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let [HostValue::String(path)] = args else {
            return Err(HostError::new("file_size takes one path"));
        };
        let size = file_size(self.cwd, path).and_then(|size| i64::try_from(size).ok());
        Ok(match size {
            Some(size) => some(HostValue::Int(size)),
            None => HostValue::Variant {
                type_name: "Option".to_owned(),
                variant_name: "None".to_owned(),
                fields: Vec::new(),
            },
        })
    }
}

fn some(value: HostValue) -> HostValue {
    HostValue::Variant {
        type_name: "Option".to_owned(),
        variant_name: "Some".to_owned(),
        fields: vec![value],
    }
}

fn file_size(cwd: &Path, path: &str) -> Option<u64> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => cm_core::project::user_home().ok()?.join(rest),
        None => PathBuf::from(path),
    };
    let meta = cwd.join(path).metadata().ok()?;
    meta.is_file().then_some(meta.len())
}

pub struct Runner {
    pub policy: Policy,
    session: Session,
}

pub struct Run {
    /// The returned value, or why the run failed.
    pub value: Result<HostValue, String>,
    pub transcript: Option<Transcript>,
}

impl Runner {
    pub fn new(policy: Policy) -> Self {
        let session = Session::new(policy.program.clone());
        Self { policy, session }
    }

    pub fn run(&mut self, export: &str, args: &[HostValue], cwd: &Path, record: bool) -> Run {
        let mut host = Files { cwd };
        let (outcome, transcript) = if record {
            match self.session.record(&mut host, export, args, LIMITS) {
                Ok((outcome, transcript)) => (outcome.map_err(|t| t.message), Some(transcript)),
                Err(e) => (Err(e.to_string()), None),
            }
        } else {
            let outcome = self.session.call(&mut host, export, args, LIMITS);
            (outcome.map_err(|e| e.to_string()), None)
        };
        Run {
            value: outcome.map(|o| o.value),
            transcript,
        }
    }

    /// The patterns that the policy adds to the built-in redaction.
    pub fn patterns(&mut self) -> Result<Vec<Pattern>, String> {
        let value = self.run("redactions", &[], Path::new("/"), false).value?;
        let rules = decision::redactions(&value).ok_or("redactions() returned an unknown value")?;
        rules
            .into_iter()
            .map(|(name, pattern)| Pattern::new(&name, &pattern))
            .collect()
    }
}

/// A redaction rule of a user policy.
pub struct Pattern {
    marker: String,
    regex: Regex,
}

impl Pattern {
    fn new(name: &str, pattern: &str) -> Result<Self, String> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if name.is_empty() || name.len() > 40 || !name.chars().all(plain) {
            return Err(format!(
                "the redaction name `{name}` must be 1 to 40 letters, digits, `-` or `_`"
            ));
        }
        let regex = regex::RegexBuilder::new(pattern)
            .size_limit(1_048_576)
            .build()
            .map_err(|e| format!("the redaction pattern `{name}` is not valid: {e}"))?;
        if regex.is_match("") {
            return Err(format!("the redaction pattern `{name}` matches an empty text"));
        }
        Ok(Self {
            marker: format!("[redacted:{name}]"),
            regex,
        })
    }

    /// Replace every match. Gives the new text and the number of matches, or `None` when there are none.
    pub fn apply(&self, text: &str) -> Option<(String, usize)> {
        let hits = self.regex.find_iter(text).count();
        (hits > 0).then(|| {
            let replaced = self.regex.replace_all(text, regex::NoExpand(&self.marker));
            (replaced.into_owned(), hits)
        })
    }
}
