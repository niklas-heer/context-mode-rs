//! Policies for tests, made by editing the built-in one.
//!
//! The tests do not depend on the fields of the facts. The edits
//! look at the facts through Morrow's debug format, which holds every field.

use std::path::PathBuf;

use serde_json::Value;

use crate::proc::Finished;
use crate::world::{World, write};

/// The built-in policy as `policy init <file>` writes it, or prints it.
#[track_caller]
pub fn built_in(world: &World) -> String {
    let file = world.outside("policies/built-in.mr");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // `init` never writes over a file.
    let _ = std::fs::remove_file(&file);
    let output = world.run(&["policy", "init", file.to_str().unwrap()]).ok();
    let source = std::fs::read_to_string(&file).unwrap_or(output);
    assert!(source.contains("fn pre_tool("), "not a policy: {source}");
    without_tests(&source)
}

/// The file tests its own rules, and an edited rule would fail them.
fn without_tests(source: &str) -> String {
    let mut inside = false;
    let keep = source.lines().filter(|line| {
        inside |= line.starts_with("test \"");
        let dropped = inside;
        inside &= *line != "}";
        !dropped
    });
    keep.flat_map(|line| [line, "\n"]).collect()
}

/// Denies every call, and every run of ours, whose facts contain `marker`.
#[track_caller]
pub fn deny(source: &str, marker: &str) -> String {
    let source = at_start_of(source, "pre_tool", |facts| {
        format!(
            "if f\"{{{facts}:?}}\".contains(\"{marker}\") {{ \
             return PreDecision::Deny(\"e2e\", \"e2e rule {marker}\") }}"
        )
    });
    at_start_of(&source, "sandbox", |request| {
        format!(
            "if f\"{{{request}:?}}\".contains(\"{marker}\") {{ \
             return host.SandboxGrant(run: false, network: false, write: false, reason: \"e2e rule {marker}\") }}"
        )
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
    at_start_of(source, "pre_tool", |_| {
        "if true { return PreDecision::Allow }".to_owned()
    })
}

/// Asks the host for something that no recording has, when the facts contain `marker`.
#[track_caller]
pub fn new_host_call(source: &str, marker: &str) -> String {
    at_start_of(source, "pre_tool", |facts| {
        format!(
            "if f\"{{{facts}:?}}\".contains(\"{marker}\") {{\n        \
             let size = host.file_size(\"never/asked/before.txt\")\n        \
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
