//! Policies for tests, made by editing the built-in one.
//!
//! `docs/architecture.md` gives the signatures of the policy functions but not the fields of the facts. The edits
//! therefore look at the facts through Morrow's debug format, which holds every field.

use std::path::PathBuf;

use serde_json::Value;

use crate::proc::Finished;
use crate::world::{World, write};

/// The built-in policy as `policy init <file>` writes it, or prints it.
#[track_caller]
pub fn built_in(world: &World) -> String {
    let file = world.outside("policies/built-in.mr");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let output = world.run(&["policy", "init", file.to_str().unwrap()]).ok();
    let source = std::fs::read_to_string(&file).unwrap_or(output);
    assert!(source.contains("fn pre_tool("), "not a policy: {source}");
    source
}

/// Denies every call whose facts contain `marker`.
#[track_caller]
pub fn deny(source: &str, marker: &str) -> String {
    let verdict = deny_expression(source, marker);
    at_start_of(source, "pre_tool", |facts| {
        format!("if f\"{{{facts}:?}}\".contains(\"{marker}\") {{ return {verdict} }}")
    })
}

/// Divides by zero in `function` when the facts contain `marker`.
#[track_caller]
pub fn trap(source: &str, function: &str, marker: &str) -> String {
    at_start_of(source, function, |facts| {
        format!(
            "let seen = f\"{{{facts}:?}}\"\n    \
             if seen.contains(\"{marker}\") {{\n        \
             let none = seen.byte_len() - seen.byte_len()\n        \
             let broken = 1 / none\n        \
             assert(broken == 0)\n    }}"
        )
    })
}

/// Loops until the fuel is gone when the facts contain `marker`.
#[track_caller]
pub fn endless(source: &str, marker: &str) -> String {
    at_start_of(source, "pre_tool", |facts| {
        format!(
            "if f\"{{{facts}:?}}\".contains(\"{marker}\") {{\n        \
             let mut n = 1\n        \
             while n > 0 {{ n = n % 7 + 1 }}\n    }}"
        )
    })
}

/// Allows every call before any other rule of the policy is looked at.
#[track_caller]
pub fn allow_all(source: &str) -> String {
    let (_, body) = source.split_once("enum PreDecision").expect("the decision type");
    let (variants, _) = body.split_once('}').unwrap();
    let allow = ["Allow", "Continue", "Pass"]
        .into_iter()
        .find(|v| variants.split(|c: char| !c.is_alphanumeric()).any(|w| w == *v))
        .unwrap_or_else(|| panic!("no variant that allows a call: {variants}"));
    at_start_of(source, "pre_tool", |_| {
        format!("if true {{ return PreDecision::{allow} }}")
    })
}

/// Asks the host for something that no recording has, when the facts contain `marker`.
#[track_caller]
pub fn new_host_call(source: &str, marker: &str) -> String {
    at_start_of(source, "pre_tool", |facts| {
        format!(
            "if f\"{{{facts}:?}}\".contains(\"{marker}\") {{\n        \
             let size = file_size(\"never/asked/before.txt\")\n        \
             assert(size.is_none())\n    }}"
        )
    })
}

pub fn save(world: &World, name: &str, source: &str) -> PathBuf {
    write(&world.outside("policies").join(name), source)
}

#[track_caller]
pub fn activate(world: &World, source: &str) {
    let file = save(world, "next.mr", source);
    world.run(&["policy", "activate", file.to_str().unwrap()]).ok();
}

/// `policy impact <file> --json` with its exit code.
#[track_caller]
pub fn impact(world: &World, source: &str) -> (Finished, Value) {
    let file = save(world, "changed.mr", source);
    let output = world.run(&["policy", "impact", file.to_str().unwrap(), "--json"]);
    let value = serde_json::from_str(&output.out())
        .unwrap_or_else(|e| panic!("no JSON report ({e}): {} {}", output.out(), output.err()));
    (output, value)
}

#[track_caller]
fn at_start_of(source: &str, function: &str, code: impl Fn(&str) -> String) -> String {
    let start = source
        .find(&format!("fn {function}("))
        .unwrap_or_else(|| panic!("the policy has no {function}"));
    let (before, rest) = source.split_at(start);
    let (_, after_paren) = rest.split_once('(').unwrap();
    let (facts, _) = after_paren.split_once(':').unwrap();
    let (signature, body) = rest.split_once('{').unwrap();
    format!("{before}{signature}{{\n    {}\n{body}", code(facts.trim()))
}

/// The payload of `Deny` depends on the declaration of the enum. Each field gets a text.
fn deny_expression(source: &str, marker: &str) -> String {
    let fields = source
        .split_once("enum PreDecision")
        .and_then(|(_, body)| body.split_once("Deny("))
        .and_then(|(_, rest)| rest.split_once(')'))
        .map_or(2, |(payload, _)| {
            payload.split(',').filter(|f| !f.trim().is_empty()).count()
        });
    let texts = vec![format!("\"e2e rule {marker}\""); fields];
    format!("PreDecision::Deny({})", texts.join(", "))
}
