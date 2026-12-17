//! Runs the built binary in a home directory of its own.

#![allow(clippy::unwrap_used, clippy::panic, reason = "helpers of tests may panic")]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const BINARY: &str = env!("CARGO_BIN_EXE_context-mode-rs");

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("work")).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        fs::write(self.path(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    /// Only what we pass reaches the program, so it never sees the agents of this machine.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(args)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("PATH", self.path("tools"))
            .current_dir(self.path("work"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn hook(&self, args: &[&str], input: &[u8]) -> Output {
        let mut child = self.command(args).stdin(Stdio::piped()).spawn().unwrap();
        // The program may end without reading.
        let _ = child.stdin.take().unwrap().write_all(input);
        child.wait_with_output().unwrap()
    }
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn state(report: &Value, agent: &str) -> String {
    let rows = report.as_array().unwrap();
    let row = rows.iter().find(|r| r["agent"] == agent).unwrap();
    row["state"].as_str().unwrap().to_owned()
}

#[test]
fn a_hook_always_lets_the_agent_continue() {
    // HK-1
    let home = Home::new();
    let event = br#"{"hook_event_name":"PreToolUse","session_id":"s","cwd":"/","tool_name":"Bash","tool_input":{"command":"true"}}"#;
    for (args, input) in [
        (&["hook", "--agent", "claude-code"][..], &event[..]),
        (&["hook", "--agent", "claude-code"], b"not json"),
        (&["hook", "--agent", "claude-code"], b""),
        (&["hook", "--agent=codex"], b"{}"),
        (&["hook", "--agent", "nobody"], b"{}"),
        (&["hook", "--agent"], b"{}"),
        (&["hook"], b"{}"),
        (&["hook", "--wrong", "x", "y"], b"{}"),
    ] {
        let out = home.hook(args, input);
        assert_eq!(code(&out), 0, "{args:?} {out:?}");
        assert!(out.stdout.is_empty(), "{args:?} {out:?}");
    }
    home.write(".context-mode-rs/config.toml", "[sandbox\n");
    assert_eq!(code(&home.hook(&["hook", "--agent", "codex"], event)), 0);
}

#[test]
fn usage_errors_have_their_own_code() {
    let home = Home::new();
    for (args, want) in [
        (&["--version"][..], 0),
        (&["--help"], 0),
        (&["hook", "--help"], 0),
        (&[], 2),
        (&["nothing"], 2),
        (&["mcp"], 2),
        (&["mcp", "--agent", "nobody"], 2),
        (&["purge"], 2),
        (&["purge", "--project", "--source", "s1"], 2),
        (&["setup", "--list", "--yes"], 2),
        (&["run"], 2),
    ] {
        let out = home.run(args);
        assert_eq!(code(&out), want, "{args:?} {out:?}");
    }
    let out = home.run(&["mcp", "--agent", "nobody"]);
    assert!(text(&out.stderr).contains("claude-code, codex"), "{out:?}");
}

#[test]
fn every_failed_policy_command_ends_with_3() {
    // PO-6: 1 and 2 have a meaning of their own.
    let home = Home::new();
    for args in [
        &["policy", "check", "missing.mr"][..],
        &["policy", "activate", "missing.mr"],
        &["policy", "impact", "missing.mr"],
        &["policy", "impact"],
        &["policy", "inspect", "x"],
        &["policy", "nothing"],
    ] {
        assert_eq!(code(&home.run(args)), 3, "{args:?}");
    }
    let status = home.run(&["policy", "status", "--json"]);
    assert_eq!(json(&status)["active"], "default");
}

#[test]
fn policy_init_never_replaces_a_file() {
    let home = Home::new();
    assert_eq!(code(&home.run(&["policy", "init"])), 0);
    home.write("work/policy.mr", "mine");
    let out = home.run(&["policy", "init"]);
    assert_eq!(code(&out), 3);
    assert!(text(&out.stderr).contains("exists already"), "{out:?}");
    assert_eq!(home.read("work/policy.mr"), "mine");
}

#[test]
fn setup_needs_a_terminal_or_yes() {
    // SU-6
    let home = Home::new();
    home.write(".claude/settings.json", "{}\n");
    for args in [
        &["setup"][..],
        &["setup", "--remove"],
        &["setup", "--json"],
        &["setup", "--agents", "claude-code"],
    ] {
        let out = home.run(args);
        assert_eq!(code(&out), 2, "{args:?}");
        let why = text(&out.stderr);
        assert!(why.contains("terminal") && why.contains("--yes"), "{why}");
    }
    assert_eq!(home.read(".claude/settings.json"), "{}\n");
    assert!(!home.path(".context-mode-rs").exists());
}

#[test]
fn setup_writes_once_and_remove_restores() {
    // SU-1, SU-2, SU-7
    let home = Home::new();
    let settings = "{\n  // mine\n  \"model\": \"opus\"\n}\n";
    home.write(".claude/settings.json", settings);
    home.write(".codex/config.toml", "model = \"gpt\"\n");
    home.write("tools/copilot", "");
    let agents = "claude-code,codex,copilot-cli,kiro";
    let args = ["setup", "--yes", "--json", "--agents", agents];

    let out = home.run(&args);
    assert_eq!(code(&out), 0, "{out:?}");
    let report = json(&out);
    for agent in ["claude-code", "codex", "copilot-cli"] {
        assert_eq!(state(&report, agent), "written", "{report:#}");
    }
    assert_eq!(state(&report, "kiro"), "skipped");
    assert!(home.read(".claude/settings.json").contains(BINARY));
    let checks = report[0]["checks"].as_array().unwrap();
    assert!(checks.iter().all(|c| c["status"] != "FAIL"), "{checks:#?}");

    let written = home.read(".claude/settings.json");
    let report = json(&home.run(&args));
    assert_eq!(state(&report, "claude-code"), "unchanged");
    assert_eq!(home.read(".claude/settings.json"), written);

    let out = home.run(&["setup", "--yes", "--remove"]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert_eq!(home.read(".claude/settings.json"), settings);
    assert_eq!(home.read(".codex/config.toml"), "model = \"gpt\"\n");
    assert!(!home.path(".claude.json").exists());
    assert!(!home.path(".copilot/hooks/context-mode-rs.json").exists());
    let again = home.run(&["setup", "--yes", "--remove", "--json"]);
    assert_eq!(state(&json(&again), "codex"), "skipped");
}

#[test]
fn agents_that_share_a_file_are_set_up_and_removed_together() {
    let home = Home::new();
    home.write("tools/copilot", "");
    home.write("tools/code", "");
    let hooks = ".copilot/hooks/context-mode-rs.json";
    let out = home.run(&["setup", "--yes"]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert_eq!(text(&out.stdout).matches(hooks).count(), 1);
    assert!(home.path(hooks).exists());
    let out = home.run(&["setup", "--yes", "--remove"]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert!(!home.path(hooks).exists());
    assert!(!home.path(".config/Code/User/mcp.json").exists());
}

#[test]
fn a_dry_run_shows_the_changed_lines_only() {
    // SU-1. The lines around a change can hold secrets of other programs.
    let home = Home::new();
    home.write(
        ".claude.json",
        "{\n  \"token\": \"hunter2\",\n  \"mcpServers\": {\n    \"a\": {\"env\": {\"KEY\": \"hunter2\"}}\n  },\n  \"z\": 1\n}\n",
    );
    let before = home.read(".claude.json");
    let out = home.run(&["setup", "--dry-run"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let shown = text(&out.stdout);
    assert!(
        shown.contains("context-mode-rs") && shown.contains("\n+"),
        "{shown}"
    );
    assert!(!shown.contains("\"token\""), "{shown}");
    assert_eq!(home.read(".claude.json"), before);
    assert!(!home.path(".claude").exists());
    assert!(!home.path(".context-mode-rs").exists());
}

#[test]
fn one_broken_file_does_not_stop_the_other_agents() {
    // SU-3
    let home = Home::new();
    home.write(".claude/settings.json", "{ broken");
    home.write(".codex/config.toml", "");
    let out = home.run(&["setup", "--yes", "--json"]);
    assert_eq!(code(&out), 1);
    let report = json(&out);
    assert_eq!(state(&report, "claude-code"), "failed");
    assert_eq!(state(&report, "codex"), "written");
    assert_eq!(home.read(".claude/settings.json"), "{ broken");
    assert!(!home.path(".claude.json").exists());
}

#[test]
fn list_and_print_write_nothing() {
    // SU-1
    let home = Home::new();
    home.write(".codex/config.toml", "");
    let rows = json(&home.run(&["setup", "--list", "--json"]));
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 11);
    let codex = rows.iter().find(|r| r["agent"] == "codex").unwrap();
    assert_eq!(codex["set_up"], false);
    assert!(Path::new(codex["found"].as_str().unwrap()).ends_with(".codex"));
    let out = home.run(&["setup", "--print", "codex"]);
    let shown = text(&out.stdout);
    assert!(
        shown.contains("[mcp_servers.context-mode-rs]") && shown.contains("/hooks"),
        "{shown}"
    );
    assert!(!home.path(".context-mode-rs").exists());
}

#[test]
fn doctor_has_a_row_per_check_and_a_fix_per_failure() {
    // DR-1, DR-2
    let home = Home::new();
    let out = home.run(&["doctor", "--json"]);
    assert_eq!(code(&out), 1);
    assert!(text(&out.stdout).contains("context-mode-rs setup"), "{out:?}");

    home.write(".claude/settings.json", "{}");
    home.write(".context-mode-rs/config.toml", "[sandbox]\nallow_netwrk = true\n");
    home.run(&["setup", "--yes"]);
    let out = home.run(&["doctor", "--json"]);
    let rows = json(&out);
    let rows = rows.as_array().unwrap();
    let ids: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    for id in [
        "version",
        "config",
        "sandbox",
        "runtimes",
        "policy",
        "project",
        "database",
        "host-config",
        "hooks",
        "hook-round-trip",
        "double-registration",
        "hook-seen",
    ] {
        assert_eq!(ids.iter().filter(|i| **i == id).count(), 1, "{id} in {ids:?}");
    }
    for row in rows {
        assert!(row["status"] != "FAIL" || row["fix"].is_string(), "{row}");
    }
    let config = rows.iter().find(|r| r["id"] == "config").unwrap();
    assert!(
        config["detail"].as_str().unwrap().contains("config.toml:2"),
        "{config}"
    );
    // Looking does not create a store.
    assert!(!home.path(".context-mode-rs/projects").exists());
    let table = text(&home.run(&["doctor"]).stdout);
    assert!(
        table.contains("PASS  version") && table.contains("\nclaude-code\n"),
        "{table}"
    );
}

#[test]
fn upgrade_repairs_our_entries_and_keeps_a_timeout() {
    // UP-1
    let home = Home::new();
    home.write(".claude/settings.json", "{}");
    home.run(&["setup", "--yes"]);
    let stale = home
        .read(".claude/settings.json")
        .replace(BINARY, "/old/context-mode-rs")
        .replace("\"timeout\": 10", "\"timeout\": 42");
    home.write(".claude/settings.json", &stale);
    let out = home.run(&["upgrade"]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert!(text(&out.stdout).contains("To update"), "{out:?}");
    let after = home.read(".claude/settings.json");
    assert_eq!(after, stale.replace("/old/context-mode-rs", BINARY));
    assert!(!home.path(".codex").exists());
    let out = home.run(&["upgrade", "--agents", "codex"]);
    assert!(text(&out.stdout).contains("codex is not set up"), "{out:?}");
}

#[test]
fn uninstall_deletes_data_only_when_told() {
    // UP-2
    let home = Home::new();
    home.write(".claude/settings.json", "{}");
    home.write(".codex/config.toml", "");
    home.write(".context-mode-rs/projects/k/context.db", "x");
    home.write(".context-mode-rs/config.toml", "");
    home.run(&["setup", "--yes"]);
    let out = home.run(&["uninstall"]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert_eq!(home.read(".claude/settings.json"), "{}");
    assert_eq!(home.read(".codex/config.toml"), "");
    assert!(home.path(".context-mode-rs/projects/k/context.db").exists());
    assert!(text(&out.stdout).contains("still in"), "{out:?}");

    home.run(&["uninstall", "--confirm-delete"]);
    assert!(!home.path(".context-mode-rs/projects").exists());
    assert!(home.path(".context-mode-rs/config.toml").exists());
}

#[test]
fn a_closed_pipe_is_not_an_error() {
    let home = Home::new();
    let mut child = home
        .command(&["setup", "--print", "claude-code"])
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}

#[test]
fn the_data_directory_can_be_moved() {
    // SQ-1
    let home = Home::new();
    home.write(".claude/settings.json", "{}");
    let data = home.path("data");
    let run = |value: &Path| {
        home.command(&["setup", "--yes"])
            .env("CONTEXT_MODE_RS_HOME", value)
            .output()
            .unwrap()
    };
    assert_eq!(code(&run(Path::new("relative"))), 1);
    assert_eq!(code(&run(&data)), 0);
    assert!(data.join("setup/originals.json").exists());
    assert!(!home.path(".context-mode-rs").exists());
}
