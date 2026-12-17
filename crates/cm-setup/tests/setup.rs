#![allow(clippy::unwrap_used, reason = "helpers of tests may panic")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use cm_core::AgentId;
use cm_core::ops::{Check, Status};
use cm_setup::Found;
use common::{Home, program};
use serde_json::{Value, json};

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn row<'a>(checks: &'a [Check], id: &str) -> &'a Check {
    checks.iter().find(|c| c.id == id).unwrap()
}

#[test]
fn every_agent_installs_once_and_leaves_nothing_behind() {
    // SU-2, AG-3
    for agent in AgentId::ALL {
        let home = Home::new();
        assert!(!home.setup.is_set_up(agent).unwrap(), "{agent}");
        home.install(agent);
        assert!(home.setup.is_set_up(agent).unwrap(), "{agent}");
        let first = home.files();
        assert!(!first.is_empty());
        let all = first
            .values()
            .map(|b| String::from_utf8_lossy(b))
            .collect::<String>();
        assert!(all.contains(home.setup.binary.to_str().unwrap()), "{agent}");

        let again = home.setup.plan(agent).unwrap();
        assert!(again.files.is_empty(), "{agent}: {:?}", again.files);

        home.remove(agent);
        assert!(home.files().is_empty(), "{agent} left {:?}", home.files().keys());
        assert!(!home.setup.home.join("setup/originals.json").exists());
    }
}

#[test]
fn setup_never_writes_an_instruction_file() {
    // SU-5
    let home = Home::new();
    for agent in AgentId::ALL {
        for file in home.setup.plan(agent).unwrap().files {
            assert!(file.path.extension().is_none_or(|e| e != "md"), "{file:?}");
        }
    }
}

const CLAUDE: &str = r#"{
  // my settings
  "model": "opus",
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "my-check" }] }, // keep me
    ],
  },
  "zeta": 1,
  "alpha": [1, 2],
}
"#;

#[test]
fn comments_order_and_other_entries_survive() {
    // SU-3
    let home = Home::new();
    home.write(".claude/settings.json", CLAUDE);
    home.install(AgentId::ClaudeCode);
    let after = home.read(".claude/settings.json");
    for line in CLAUDE.lines().filter(|l| l.trim().len() > 3) {
        assert!(after.contains(line.trim_end_matches(',')), "lost {line}\n{after}");
    }
    assert!(after.find("zeta") < after.find("alpha"));
    assert!(after.contains("hook --agent claude-code"));
    home.remove(AgentId::ClaudeCode);
    assert_eq!(home.read(".claude/settings.json"), CLAUDE);
}

#[test]
fn an_edited_file_loses_only_our_entries() {
    // SU-2
    let home = Home::new();
    home.write(".claude/settings.json", CLAUDE);
    home.install(AgentId::ClaudeCode);
    let edited = home
        .read(".claude/settings.json")
        .replace("\"opus\"", "\"sonnet\"");
    home.write(".claude/settings.json", &edited);
    home.remove(AgentId::ClaudeCode);
    assert_eq!(
        home.read(".claude/settings.json"),
        CLAUDE.replace("\"opus\"", "\"sonnet\"")
    );
}

#[test]
fn the_original_survives_an_edit_and_an_upgrade() {
    // SU-2, UP-1
    let home = Home::new();
    home.write(".codex/config.toml", "model = \"gpt\"\n");
    home.install(AgentId::Codex);
    let edited = home.read(".codex/config.toml").replace("gpt", "sol");
    home.write(".codex/config.toml", &edited.replace("\"mcp\", ", ""));
    home.install(AgentId::Codex);
    assert_eq!(home.read(".codex/config.toml"), edited);
    home.remove(AgentId::Codex);
    assert_eq!(home.read(".codex/config.toml"), "model = \"sol\"\n");
}

#[test]
fn an_edited_plugin_is_kept_as_a_copy() {
    // SU-2
    let file = ".config/opencode/plugins/context-mode-rs.js";
    for upgrade in [true, false] {
        let home = Home::new();
        home.install(AgentId::OpenCode);
        let edited = format!("{}// mine\n", home.read(file));
        home.write(file, &edited);
        if upgrade {
            home.install(AgentId::OpenCode);
            assert!(!home.read(file).contains("// mine"));
        } else {
            home.remove(AgentId::OpenCode);
            assert!(!home.path.join(file).exists());
        }
        assert_eq!(home.read(&format!("{file}.edited")), edited);
        home.install(AgentId::OpenCode);
        home.remove(AgentId::OpenCode);
        assert!(!home.path.join(format!("{file}.edited-2")).exists());
    }
}

#[test]
fn no_edit_of_a_plugin_is_lost() {
    // SU-2
    let file = ".config/opencode/plugins/context-mode-rs.js";
    let home = Home::new();
    home.write(file, "// the user's own file\n");
    home.install(AgentId::OpenCode);
    let ours = home.read(file);
    // A comment in front of our first line.
    let first = format!("// first edit\n{ours}");
    home.write(file, &first);
    assert!(home.setup.is_set_up(AgentId::OpenCode).unwrap());
    home.install(AgentId::OpenCode);
    assert_eq!(home.read(file), ours);
    let second = format!("{ours}// second edit\n");
    home.write(file, &second);
    home.remove(AgentId::OpenCode);
    assert_eq!(home.read(&format!("{file}.edited")), first);
    assert_eq!(home.read(&format!("{file}.edited-2")), second);
    assert_eq!(home.read(file), "// the user's own file\n");
    assert!(!home.setup.is_set_up(AgentId::OpenCode).unwrap());
}

#[test]
fn toml_comments_and_other_servers_survive() {
    // SU-3
    let home = Home::new();
    let before = "# top\nmodel = \"gpt\" # why\n\n[mcp_servers.other]\ncommand = \"x\"\n\n[features]\nhooks = true\n# end\n";
    home.write(".codex/config.toml", before);
    home.install(AgentId::Codex);
    let after = home.read(".codex/config.toml");
    for line in before.lines() {
        assert!(after.contains(line), "lost {line}\n{after}");
    }
    assert!(after.contains("[mcp_servers.context-mode-rs]"), "{after}");
    assert!(after.contains("tool_timeout_sec = 660"), "{after}");
    home.remove(AgentId::Codex);
    assert_eq!(home.read(".codex/config.toml"), before);
}

#[test]
fn an_upgrade_keeps_the_users_timeouts_and_switches() {
    // UP-1
    let home = Home::new();
    for agent in AgentId::ALL {
        home.install(agent);
    }
    for (file, old, new) in [
        (".claude/settings.json", "\"timeout\": 10", "\"timeout\": 42"),
        (
            ".gemini/extensions/context-mode-rs/hooks/hooks.json",
            "\"timeout\": 10000",
            "\"timeout\": 42",
        ),
        (
            ".copilot/hooks/context-mode-rs.json",
            "\"timeoutSec\": 10",
            "\"timeoutSec\": 42",
        ),
        (
            ".kiro/hooks/context-mode-rs.json",
            "\"enabled\": true",
            "\"enabled\": false",
        ),
        (
            ".zcode/cli/config.json",
            "\"timeoutMs\": 10000",
            "\"timeoutMs\": 42",
        ),
        (
            ".codex/config.toml",
            "tool_timeout_sec = 660",
            "tool_timeout_sec = 42",
        ),
    ] {
        let text = home.read(file);
        assert!(text.contains(old), "{file}\n{text}");
        home.write(file, &text.replace(old, new));
    }
    let edited = home.files();
    let mut moved = Home::new();
    moved.setup.env = home.setup.env.clone();
    moved.setup.home.clone_from(&home.setup.home);
    for agent in AgentId::ALL {
        assert!(home.setup.plan(agent).unwrap().files.is_empty(), "{agent}");
        // The binary is somewhere else now: only its path changes.
        let plan = moved.setup.plan(agent).unwrap();
        assert!(!plan.files.is_empty(), "{agent}");
        for file in plan.files {
            let back = file.after.unwrap().replace(
                moved.setup.binary.to_str().unwrap(),
                home.setup.binary.to_str().unwrap(),
            );
            let name = file.path.strip_prefix(&home.path).unwrap();
            assert_eq!(back.as_bytes(), edited[name], "{}", name.display());
        }
    }
}

#[test]
fn a_broken_file_is_never_written() {
    // SU-3
    for (agent, file, text) in [
        (AgentId::ClaudeCode, ".claude/settings.json", "{ \"a\": "),
        (AgentId::ClaudeCode, ".claude/settings.json", "{ a: 1 }"),
        (AgentId::ClaudeCode, ".claude/settings.json", "[]"),
        (AgentId::ClaudeCode, ".claude/settings.json", "{\"hooks\": []}"),
        (
            AgentId::ClaudeCode,
            ".claude/settings.json",
            "{\"hooks\": {}, \"hooks\": {}}",
        ),
        (AgentId::Codex, ".codex/config.toml", "a = = 1"),
        (AgentId::Codex, ".codex/config.toml", "mcp_servers = 3"),
    ] {
        let home = Home::new();
        home.write(file, text);
        let e = home.setup.plan(agent).unwrap_err().to_string();
        assert!(
            e.contains(file) && e.contains("Nothing was written"),
            "{text}: {e}"
        );
        assert_eq!(home.read(file), text);
    }
}

#[test]
fn a_failed_step_restores_every_file() {
    // SU-1, SU-4
    let home = Home::new();
    home.write(".claude.json", "{\"userID\": \"u\"}");
    home.write(".claude/settings.json", CLAUDE);
    let before = home.files();
    let mut plan = home.setup.plan(AgentId::ClaudeCode).unwrap();
    assert_eq!(plan.files.len(), 2);
    // The last file changed after the plan was made.
    plan.files[1].before = Some("{}".to_owned());
    let e = home.setup.apply(&plan).unwrap_err().to_string();
    assert!(e.contains("changed by another program"), "{e}");
    assert_eq!(home.files(), before);
    assert!(!home.setup.home.join("setup/originals.json").exists());

    // A directory that cannot be made stops an extension after its first file.
    let mut plan = home.setup.plan(AgentId::Gemini).unwrap();
    home.write("blocked", "");
    plan.files[1].path = home.path.join("blocked/hooks.json");
    assert!(home.setup.apply(&plan).is_err());
    assert!(!home.path.join(".gemini").exists());
}

#[test]
fn links_and_modes_stay() {
    // SU-4
    let home = Home::new();
    home.write("dotfiles/settings.json", "{}\n");
    let real = home.path.join("dotfiles/settings.json");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
    fs::create_dir_all(home.path.join(".claude")).unwrap();
    let link = home.path.join(".claude/settings.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    home.install(AgentId::ClaudeCode);
    assert!(link.is_symlink());
    assert!(home.read("dotfiles/settings.json").contains("hook --agent"));
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640);
    let state = home.path.join(".claude.json");
    assert_eq!(fs::metadata(state).unwrap().permissions().mode() & 0o777, 0o600);
    home.remove(AgentId::ClaudeCode);
    assert!(link.is_symlink());
    assert_eq!(home.read("dotfiles/settings.json"), "{}\n");
}

#[test]
fn claude_code_gets_anchored_matchers_and_seconds() {
    // AG-2, AG-3, AG-3b
    let home = Home::new();
    home.install(AgentId::ClaudeCode);
    let binary = home.setup.binary.to_str().unwrap();
    let hooks = &json(&home.read(".claude/settings.json"))["hooks"];
    let command =
        json!({"type": "command", "command": format!("{binary} hook --agent claude-code"), "timeout": 10});
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
    ] {
        assert_eq!(hooks[event][0]["hooks"], json!([command]), "{event}");
    }
    let before = hooks["PreToolUse"][0]["matcher"].as_str().unwrap();
    let after = hooks["PostToolUse"][0]["matcher"].as_str().unwrap();
    for tool in ["Bash", "Read", "Grep", "Glob", "WebFetch", "Edit", "Write"] {
        assert!(before.contains(tool) && after.contains(tool), "{tool}");
    }
    assert!(before.starts_with("^(") && before.ends_with(")$"), "{before}");
    assert!(
        after.contains("mcp__.+") && !before.contains("mcp__.+"),
        "{after}"
    );
    let server = &json(&home.read(".claude.json"))["mcpServers"]["context-mode-rs"];
    assert_eq!(
        server,
        &json!({"type": "stdio", "command": binary, "args": ["mcp", "--agent", "claude-code"]})
    );
}

#[test]
fn gemini_and_qwen_get_an_extension_with_milliseconds() {
    // AG-3b
    let home = Home::new();
    for (agent, dir, manifest, event) in [
        (AgentId::Gemini, ".gemini", "gemini-extension.json", "BeforeTool"),
        (AgentId::Qwen, ".qwen", "qwen-extension.json", "PreToolUse"),
    ] {
        home.install(agent);
        let dir = format!("{dir}/extensions/context-mode-rs");
        let about = json(&home.read(&format!("{dir}/{manifest}")));
        assert_eq!(about["name"], "context-mode-rs");
        assert_eq!(about["mcpServers"]["context-mode-rs"]["args"][2], agent.as_str());
        let hooks = json(&home.read(&format!("{dir}/hooks/hooks.json")));
        assert_eq!(hooks["hooks"][event][0]["hooks"][0]["timeout"], 10_000);
    }
}

#[test]
fn copilot_cli_and_vs_code_share_one_hook_file() {
    let home = Home::new();
    let hooks = ".copilot/hooks/context-mode-rs.json";
    home.install(AgentId::CopilotCli);
    let text = home.read(hooks);
    home.install(AgentId::VsCode);
    assert_eq!(home.read(hooks), text);
    let entry = &json(&text)["hooks"]["preToolUse"][0];
    assert_eq!(entry["timeoutSec"], 10);
    // Copilot refuses the call when the hook fails, so a missing binary must not fail (HK-1).
    assert!(entry["command"].as_str().unwrap().ends_with(" || true"));

    home.remove(AgentId::VsCode);
    assert_eq!(home.read(hooks), text);
    home.install(AgentId::VsCode);
    let both = [AgentId::CopilotCli, AgentId::VsCode];
    for agent in both {
        let plan = home.setup.plan_removal_with(agent, &both).unwrap();
        home.setup.apply(&plan).unwrap();
    }
    assert!(home.files().is_empty(), "{:?}", home.files().keys());
}

#[test]
fn zcode_keeps_a_switch_that_the_user_turned_off() {
    let home = Home::new();
    home.write(".zcode/cli/config.json", "{\"hooks\": {\"enabled\": false}}\n");
    home.install(AgentId::ZCode);
    let config = json(&home.read(".zcode/cli/config.json"));
    assert_eq!(config["hooks"]["enabled"], false);
    assert_eq!(
        config["hooks"]["events"]["PreToolUse"][0]["hooks"][0]["type"],
        "process"
    );
    let checks = home.setup.checks(AgentId::ZCode);
    let hooks = row(&checks, "hooks");
    assert_eq!(hooks.status, Status::Fail);
    assert!(hooks.detail.contains("hooks.enabled"), "{hooks:?}");
}

#[test]
fn omp_stays_out_of_pis_directory() {
    // SU-8
    let mut home = Home::new();
    let pi = home.path.join(".pi/agent").display().to_string();
    home.setup.env.vars.insert("PI_CODING_AGENT_DIR".to_owned(), pi);
    home.install(AgentId::Omp);
    assert!(!home.path.join(".pi").exists());
    assert!(
        home.path
            .join(".omp/agent/extensions/context-mode-rs/index.js")
            .exists()
    );
    assert_eq!(
        json(&home.read(".omp/agent/mcp.json")),
        json!({"disabledServers": ["context-mode-rs"]})
    );
}

#[test]
fn variables_move_the_files() {
    let mut home = Home::new();
    for (var, dir) in [
        ("CLAUDE_CONFIG_DIR", "c"),
        ("CODEX_HOME", "x"),
        ("XDG_CONFIG_HOME", "cfg"),
        ("CONTEXT_MODE_RS_HOME", "data"),
    ] {
        let dir = home.path.join(dir).display().to_string();
        home.setup.env.vars.insert(var.to_owned(), dir);
    }
    for agent in [AgentId::ClaudeCode, AgentId::Codex, AgentId::OpenCode] {
        home.install(agent);
    }
    let names: Vec<_> = home
        .files()
        .into_keys()
        .map(|p| p.display().to_string())
        .collect();
    assert_eq!(
        names,
        [
            "c/.claude.json",
            "c/settings.json",
            "cfg/opencode/plugins/context-mode-rs.js",
            "x/config.toml",
            "x/hooks.json"
        ]
    );
}

#[test]
fn entries_keep_the_data_directory_they_name() {
    // SU-9
    for agent in AgentId::ALL {
        let mut home = Home::new();
        let before = home.files();
        let [first, second] = ["data-one \"x\"", "data-two"].map(|d| home.path.join(d).display().to_string());
        for dir in [&first, &second] {
            let vars = &mut home.setup.env.vars;
            vars.insert("CONTEXT_MODE_RS_HOME".to_owned(), dir.clone());
            home.install(agent);
        }
        let files = home.files();
        for (name, text) in &files {
            let text = String::from_utf8_lossy(text);
            assert!(!text.contains("data-one"), "{agent}: {}: {text}", name.display());
            // OMP's list of servers names no program.
            let names_us = text.contains("--agent");
            assert_eq!(text.contains(&second), names_us, "{agent}: {}", name.display());
        }
        // An upgrade from a shell without the variable.
        home.setup.env.vars.remove("CONTEXT_MODE_RS_HOME");
        assert!(home.setup.plan(agent).unwrap().files.is_empty(), "{agent}");
        home.remove(agent);
        assert_eq!(home.files(), before, "{agent}");
    }
}

#[test]
fn detection_needs_a_program_or_a_file_of_the_agent() {
    // SU-7
    let mut home = Home::new();
    for agent in AgentId::ALL {
        assert_eq!(home.setup.detect(agent), Found::Missing, "{agent}");
    }
    home.install(AgentId::VsCode);
    assert_eq!(home.setup.detect(AgentId::CopilotCli), Found::Missing);
    program(&home.path.join("tools/codex"), "#!/bin/sh\n");
    home.setup
        .env
        .vars
        .insert("PATH".to_owned(), home.path.join("tools").display().to_string());
    let place = home.path.join("tools/codex").display().to_string();
    assert_eq!(home.setup.detect(AgentId::Codex), Found::Installed(place));
}

#[test]
fn the_manual_shows_each_file_with_its_entries() {
    // SU-1 --print
    let home = Home::new();
    for agent in AgentId::ALL {
        let text = home.setup.manual(agent).unwrap();
        for file in home.setup.plan(agent).unwrap().files {
            assert!(text.contains(file.path.to_str().unwrap()), "{agent}");
            assert!(text.contains(file.after.unwrap().trim_end()), "{agent}");
        }
    }
    assert!(home.setup.manual(AgentId::Codex).unwrap().contains("/hooks"));
    assert!(home.files().is_empty());
}

#[test]
fn checks_pass_after_setup_and_name_the_fix_before() {
    // DR-1, DR-2
    for agent in AgentId::ALL {
        let home = Home::new();
        let entry = home.setup.checks(agent);
        let entry = row(&entry, "host-config");
        assert_eq!(entry.status, Status::Fail, "{agent}");
        let fix = format!("setup --agents {agent}");
        assert!(entry.fix.as_ref().unwrap().contains(&fix), "{entry:?}");
        home.install(agent);
        for check in home.setup.checks(agent) {
            assert_eq!(check.status, Status::Pass, "{agent} {check:?}");
        }
        let left: Vec<_> = fs::read_dir(home.setup.home.join("setup"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            !left.iter().any(|n| n.to_string_lossy().starts_with("probe")),
            "{left:?}"
        );
    }
}

#[test]
fn checks_find_a_stale_path_a_dead_binary_and_a_switch() {
    // DR-2, SU-8
    let mut home = Home::new();
    for agent in AgentId::ALL {
        home.install(agent);
    }
    home.write(
        ".codex/config.toml",
        &(home.read(".codex/config.toml") + "\n[features]\nother = true\n"),
    );
    assert_eq!(
        row(&home.setup.checks(AgentId::Codex), "hooks").status,
        Status::Pass
    );
    home.write(
        ".codex/config.toml",
        &home
            .read(".codex/config.toml")
            .replace("other = true", "hooks = false"),
    );
    let checks = home.setup.checks(AgentId::Codex);
    assert!(row(&checks, "hooks").detail.contains("switched off"));

    program(&home.setup.binary, "#!/bin/sh\nexit 3\n");
    let checks = home.setup.checks(AgentId::ClaudeCode);
    let probe = row(&checks, "hook-round-trip");
    assert_eq!(probe.status, Status::Fail);
    assert!(probe.detail.contains('3'), "{probe:?}");

    // A hook that has a problem of its own still ends with 0 (HK-1), so the row has to look closer.
    program(&home.setup.binary, "#!/bin/sh\necho 'error: IO: full' >&2\n");
    let checks = home.setup.checks(AgentId::ClaudeCode);
    let probe = row(&checks, "hook-round-trip");
    assert_eq!(probe.status, Status::Warn);
    assert!(probe.detail.contains("IO: full"), "{probe:?}");

    fs::remove_file(&home.setup.binary).unwrap();
    home.setup.binary = home.path.join("bin/new/context-mode-rs");
    for agent in AgentId::ALL {
        let checks = home.setup.checks(agent);
        let entry = row(&checks, "host-config");
        assert_eq!(entry.status, Status::Fail, "{agent}");
        assert!(entry.detail.contains("does not exist"), "{entry:?}");
        if !cm_adapters::profile(agent).in_process {
            let hooks = row(&checks, "hooks");
            assert_eq!(hooks.status, Status::Fail, "{agent}: {hooks:?}");
            assert!(hooks.detail.contains("does not exist"), "{hooks:?}");
        }
    }
}

#[test]
fn checks_find_the_original_context_mode_next_to_ours() {
    // DR-2
    let cases = [
        (
            AgentId::ClaudeCode,
            ".claude/settings.json",
            r#"{"enabledPlugins": {"context-mode@context-mode": true}}"#,
        ),
        (
            AgentId::ClaudeCode,
            ".claude/settings.json",
            r#"{"enabledPlugins": {"context-mode-rs@x": true}}"#,
        ),
        (
            AgentId::ClaudeCode,
            ".claude.json",
            r#"{"mcpServers": {"context-mode": {"command": "x"}}}"#,
        ),
        (
            AgentId::Codex,
            ".codex/config.toml",
            "[mcp_servers.context-mode]\ncommand = \"x\"\n",
        ),
        (
            AgentId::Gemini,
            ".gemini/extensions/context-mode/gemini-extension.json",
            "{}",
        ),
        (
            AgentId::VsCode,
            ".copilot/hooks/context-mode.json",
            r#"{"hooks": {"preToolUse": [{"type": "command", "bash": "context-mode hook"}]}}"#,
        ),
        (
            AgentId::Pi,
            ".pi/agent/settings.json",
            r#"{"packages": ["npm:context-mode"]}"#,
        ),
        (
            AgentId::OpenCode,
            ".config/opencode/opencode.jsonc",
            r#"{"plugin": ["context-mode"],}"#,
        ),
    ];
    for (agent, file, text) in cases {
        let home = Home::new();
        // A path of the user that only looks similar.
        home.write(".claude.json", r#"{"projects": {"/src/context-mode": {}}}"#);
        home.install(agent);
        assert_eq!(
            row(&home.setup.checks(agent), "double-registration").status,
            Status::Pass
        );
        home.remove(agent);
        home.write(file, text);
        home.install(agent);
        let checks = home.setup.checks(agent);
        let double = row(&checks, "double-registration");
        assert_eq!(double.status, Status::Warn, "{agent} {text}");
        assert!(double.detail.contains("context-mode"), "{double:?}");
    }
}

#[test]
fn files_with_windows_line_ends_keep_them() {
    // SU-3
    let home = Home::new();
    let before = "{\r\n  \"model\": \"opus\"\r\n}\r\n";
    home.write(".claude/settings.json", before);
    home.install(AgentId::ClaudeCode);
    let after = home.read(".claude/settings.json");
    assert!(
        after.lines().count() > 5 && !after.replace("\r\n", "").contains('\n'),
        "{after:?}"
    );
    home.write(".claude/settings.json", &after.replace("opus", "opal"));
    home.remove(AgentId::ClaudeCode);
    assert_eq!(home.read(".claude/settings.json"), before.replace("opus", "opal"));
}
