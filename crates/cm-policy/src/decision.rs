//! Decisions of a policy, with the parts of the floor that apply to them.

use cm_core::consts::OUTPUT_CAP;
use cm_core::policy::{PostDecision, PreDecision, Weights};
use cm_core::text;
use morrow::HostValue;
use serde::{Deserialize, Serialize};

use crate::facts;

const MAX_REASON: usize = 1_500;
const MAX_RULE: usize = 80;

/// Whether a run may start with the access it asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum RunDecision {
    Run,
    Refuse { what: String, reason: String },
}

fn one_line(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text::prefix(&line, most).to_owned()
}

fn parts(value: &HostValue) -> Option<(&str, &[HostValue])> {
    match value {
        HostValue::Variant {
            variant_name, fields, ..
        } => Some((variant_name, fields)),
        _ => None,
    }
}

pub fn pre(value: &HostValue) -> Option<PreDecision> {
    let named = |rule: &str, reason: &str| (one_line(rule, MAX_RULE), one_line(reason, MAX_REASON));
    match parts(value)? {
        ("Allow", []) => Some(PreDecision::Allow),
        ("Deny", [HostValue::String(rule), HostValue::String(reason)]) => {
            let (rule, reason) = named(rule, reason);
            Some(PreDecision::Deny { rule, reason })
        }
        ("Ask", [HostValue::String(rule), HostValue::String(reason)]) => {
            let (rule, reason) = named(rule, reason);
            Some(PreDecision::Ask { rule, reason })
        }
        _ => None,
    }
}

/// `args` are the arguments of the run. They say whether a replacement is permitted at all.
pub fn post(value: &HostValue, args: &[HostValue]) -> Option<PostDecision> {
    match parts(value)? {
        ("Keep", []) => Some(PostDecision::Keep),
        ("Store", []) => Some(PostDecision::Store),
        ("Replace", [HostValue::String(rule), HostValue::Int(budget)]) => {
            let (bytes, may_replace) = facts::post_guard(args)?;
            let budget = usize::try_from(*budget).unwrap_or(0).min(OUTPUT_CAP);
            Some(if may_replace && budget < bytes {
                PostDecision::Replace {
                    rule: one_line(rule, MAX_RULE),
                    budget,
                }
            } else {
                PostDecision::Store
            })
        }
        _ => None,
    }
}

/// A policy that grants less than the run asks for refuses the run. One that grants more changes nothing.
pub fn sandbox(value: &HostValue, args: &[HostValue]) -> Option<RunDecision> {
    let (network, write) = facts::wanted_access(args)?;
    let HostValue::Record { fields, .. } = value else {
        return None;
    };
    let [
        HostValue::Bool(may_run),
        HostValue::Bool(may_network),
        HostValue::Bool(may_write),
        HostValue::String(reason),
    ] = fields.as_slice()
    else {
        return None;
    };
    let refused = [
        (!may_run, "run"),
        (network && !may_network, "network access"),
        (write && !may_write, "write access"),
    ];
    let refused = refused.into_iter().find(|(refused, _)| *refused);
    Some(refused.map_or(RunDecision::Run, |(_, what)| RunDecision::Refuse {
        what: what.to_owned(),
        reason: one_line(reason, MAX_REASON),
    }))
}

pub fn weights(value: &HostValue) -> Option<Weights> {
    let HostValue::Record { fields, .. } = value else {
        return None;
    };
    let number = |v: &HostValue| match v {
        HostValue::Int(n) => u32::try_from((*n).clamp(0, 100_000)).ok(),
        _ => None,
    };
    let numbers: Vec<u32> = fields.iter().map(number).collect::<Option<_>>()?;
    let [error, decision, prompt, edit, index, half_life] = numbers.try_into().ok()?;
    Some(Weights {
        error,
        decision,
        prompt,
        edit,
        index,
        half_life_turns: half_life.max(1),
    })
}

/// Name and pattern of each rule.
pub fn redactions(value: &HostValue) -> Option<Vec<(String, String)>> {
    let HostValue::List(rules) = value else {
        return None;
    };
    rules
        .iter()
        .map(|rule| match rule {
            HostValue::Record { fields, .. } => match fields.as_slice() {
                [HostValue::String(name), HostValue::String(pattern)] => {
                    Some((name.clone(), pattern.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}
