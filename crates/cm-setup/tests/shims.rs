//! Runs the generated JavaScript in Node.js against a small bridge process (AG-4, docs/bridge.md).

#![allow(clippy::unwrap_used, reason = "helpers of tests may panic")]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use cm_core::AgentId;
use common::{Home, program};

fn run(agent: AgentId, script: &str, vars: &[(&str, &str)]) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped: node is not installed");
        return;
    }
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shims");
    let home = Home::new();
    let bridge = std::fs::read_to_string(scripts.join("bridge.mjs")).unwrap();
    program(&home.setup.binary, &bridge);
    home.install(agent);
    let shim: PathBuf = home
        .files()
        .into_keys()
        .find(|p| p.extension().is_some_and(|e| e == "js"))
        .unwrap();
    // The real limit of 5 s would make the test slow.
    let text = home.read(shim.to_str().unwrap());
    assert!(text.contains("EVENT_TIMEOUT_MS = 5000"));
    home.write(
        shim.to_str().unwrap(),
        &text.replace("EVENT_TIMEOUT_MS = 5000", "EVENT_TIMEOUT_MS = 1000"),
    );
    let out = Command::new("node")
        .arg(scripts.join(script))
        .env("SHIM", home.path.join(shim))
        .env("BRIDGE_LOG", home.path.join("log"))
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    // Node ends by itself only when the shim keeps nothing open.
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn pi_forwards_events_and_tools() {
    run(AgentId::Pi, "pi.mjs", &[]);
}

#[test]
fn omp_forwards_events_and_tools() {
    run(AgentId::Omp, "omp.mjs", &[]);
}

#[test]
fn opencode_serves_both_generations() {
    run(AgentId::OpenCode, "opencode.mjs", &[]);
}

#[test]
fn a_bridge_of_another_version_is_left_alone() {
    run(AgentId::Pi, "refused.mjs", &[("BRIDGE_REFUSES", "1")]);
}
