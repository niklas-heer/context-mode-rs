//! GP1: install into each agent, first call, and removal.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use tests_e2e::agent::{Event, Site, Tool};
use tests_e2e::agents::{self, bridge_effect};
use tests_e2e::bridge::Bridge;
use tests_e2e::installed::{Installed, parse_jsonc, scan};
use tests_e2e::mcp::TOOLS;
use tests_e2e::proc::{self, Finished};
use tests_e2e::world::{files_below, snapshot, write};
use tests_e2e::{Host, Mcp, World, binary, cli, need, text};

/// Makes the agent look installed: its directory in the home and its program on `PATH`.
pub fn pretend(world: &World, host: &dyn Host) {
    let (dirs, programs) = host.footprint();
    for dir in dirs {
        std::fs::create_dir_all(world.home.join(dir)).unwrap();
    }
    for program in programs {
        world.program(program, "echo 1.0.0");
    }
}

#[track_caller]
pub fn set_up(world: &World, agent: &str) -> Installed {
    pretend(world, agents::by_id(agent));
    world.run(&cli::setup(&[agent])).ok();
    scan(&world.home)
}

/// Runs a hook entry as the agent does.
#[track_caller]
fn run_entry(world: &World, host: &dyn Host, command: &str, event: &Event) -> Finished {
    let site = Site {
        session: "first",
        cwd: &world.project,
        call: "t1",
        subagent: None,
    };
    let mut shell = Command::new("/bin/sh");
    world.isolate(&mut shell);
    shell.arg("-c").arg(command).envs(host.env(&site));
    proc::run(
        shell,
        host.native(&site, event).unwrap().json.to_string().as_bytes(),
    )
}

// SU-1, SU-2, AG-2, AG-3, AG-3b, AG-4, MC-3
#[track_caller]
fn install_call_remove(agent: &str) {
    let host = agents::by_id(agent);
    let world = World::new();
    pretend(&world, host);
    let original = snapshot(&world.home);

    world.run(&cli::setup(&[agent])).ok();
    let installed = scan(&world.home);
    let after_first = snapshot(&world.home);
    assert_ne!(original, after_first, "setup wrote nothing");
    world.run(&cli::setup(&[agent])).ok();
    assert_eq!(
        after_first,
        snapshot(&world.home),
        "a second run must change nothing"
    );

    if host.in_process() {
        assert!(!installed.shims.is_empty(), "no JavaScript starts our bridge");
        first_bridge_call(&world, host);
    } else {
        first_server_call(&world, host, &installed);
        for entry in &installed.hooks {
            check_entry(entry, host);
        }
        check_matchers(&world, host, &installed);
        let shell = matching(host, &installed, &Event::Pre(Tool::shell("ls")));
        let output = run_entry(&world, host, &shell, &Event::Pre(Tool::shell("ls")));
        host.effect(&Event::Pre(Tool::shell("ls")), &output).nothing();
    }

    world.run(&cli::remove(&[agent])).ok();
    assert_eq!(
        original,
        snapshot(&world.home),
        "removal must restore the original bytes"
    );
}

/// The command of the installed entry for the native name of `event`.
#[track_caller]
fn matching(host: &dyn Host, installed: &Installed, event: &Event) -> String {
    let site = Site {
        session: "s",
        cwd: Path::new("/"),
        call: "t",
        subagent: None,
    };
    let name = host.native(&site, event).unwrap().name;
    installed
        .hooks
        .iter()
        .find(|h| h.event.eq_ignore_ascii_case(&name))
        .unwrap_or_else(|| panic!("no hook for {name}: {:?}", installed.hooks))
        .command
        .clone()
}

#[track_caller]
fn check_entry(entry: &tests_e2e::installed::HookEntry, host: &dyn Host) {
    assert!(
        entry.command.contains(binary::path().to_str().unwrap()),
        "no absolute path: {entry:?}"
    );
    let timeout = entry.timeout.unwrap_or_else(|| panic!("no timeout: {entry:?}"));
    let milliseconds = matches!(host.id(), "gemini" | "qwen");
    let zcode = host.id() == "zcode";
    assert!(
        zcode || (timeout >= 1_000.0) == milliseconds,
        "wrong unit: {entry:?}"
    );
    for unrelated in ["TodoWrite", "todo_write", "save_memory", "update_todo"] {
        assert!(
            !entry.matcher.as_deref().unwrap_or_default().contains(unrelated),
            "{entry:?}"
        );
    }
}

/// The matcher before a tool names the agent's own names of the tools that we look at, and nothing matches all.
#[track_caller]
fn check_matchers(world: &World, host: &dyn Host, installed: &Installed) {
    let site = Site {
        session: "s",
        cwd: &world.project,
        call: "t",
        subagent: None,
    };
    let file = world.project.join("a.txt");
    let mut tools = vec![
        Tool::shell("ls"),
        Tool::Read(file.clone(), None),
        Tool::Edit(file),
        Tool::Fetch("https://example.com/".to_owned()),
    ];
    if host.can_ask() {
        tools.push(Tool::Own("ctx_purge".to_owned(), json!({"project": true})));
    }
    for tool in tools {
        let Some(native) = host.native(&site, &Event::Pre(tool)) else {
            continue;
        };
        let name = ["tool_name", "toolName"]
            .iter()
            .find_map(|key| native.json[key].as_str())
            .unwrap_or_else(|| panic!("no tool name: {}", native.json));
        let entry = installed
            .hooks
            .iter()
            .find(|h| h.event.eq_ignore_ascii_case(&native.name))
            .unwrap();
        let matcher = entry.matcher.as_deref().unwrap_or_default();
        let names = matcher.trim_start_matches("^(").trim_end_matches(")$");
        assert!(names.split('|').any(|n| n == name), "{name} is not in {matcher}");
    }
}

#[track_caller]
fn first_server_call(world: &World, host: &dyn Host, installed: &Installed) {
    let entry = installed
        .servers
        .first()
        .unwrap_or_else(|| panic!("no MCP server entry: {installed:?}"));
    assert!(Path::new(&entry.command[0]).is_absolute(), "{entry:?}");
    let site = Site {
        session: "first",
        cwd: &world.project,
        call: "t1",
        subagent: None,
    };
    let workspace = world.project.to_str().unwrap();
    let args: Vec<String> = entry.command[1..]
        .iter()
        .map(|a| a.replace("${workspaceFolder}", workspace))
        .collect();
    let mut command = Command::new(&entry.command[0]);
    world.isolate(&mut command);
    command.args(args).envs(host.env(&site));
    let mut server = Mcp::spawn(command);
    server.initialize("2025-11-25");
    let list = server.request("tools/list", json!({}));
    assert_eq!(list["tools"].as_array().unwrap().len(), TOOLS.len());
    server
        .call("ctx_index", json!({"content": "first words", "source": "first"}))
        .ok();
    server.search("words").has("first");
}

#[track_caller]
fn first_bridge_call(world: &World, host: &dyn Host) {
    let (mut bridge, hello) = Bridge::start(world, host.id());
    let names: Vec<&str> = hello["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(names, TOOLS);
    let args = json!({"content": "first words", "source": "first"});
    bridge.call("ctx_index", &world.project, "first", &args).ok();
    bridge
        .call(
            "ctx_search",
            &world.project,
            "first",
            &json!({"queries": ["words"]}),
        )
        .ok()
        .has("first");
}

macro_rules! per_agent {
    ($($name:ident: $agent:literal),* $(,)?) => {$(
        // SU-1, SU-2, AG-2, AG-3, AG-3b, AG-4, MC-3
        #[test]
        fn $name() {
            install_call_remove($agent);
        }
    )*};
}

per_agent! {
    installs_into_claude_code: "claude-code",
    installs_into_codex: "codex",
    installs_into_gemini: "gemini",
    installs_into_qwen: "qwen",
    installs_into_copilot_cli: "copilot-cli",
    installs_into_vscode: "vscode",
    installs_into_kiro: "kiro",
    installs_into_zcode: "zcode",
    installs_into_pi: "pi",
    installs_into_omp: "omp",
    installs_into_opencode: "opencode",
}

fn run_js_host(script: &str, agent: &str) -> Value {
    let world = World::new();
    let installed = set_up(&world, agent);
    let shim = installed.shims.first().expect("a shim").clone();
    let mut node = Command::new("node");
    world.isolate(&mut node);
    let host = Path::new(env!("CARGO_MANIFEST_DIR")).join("hosts").join(script);
    node.arg(host).arg(shim).arg(&world.project);
    let output = proc::run(node, b"").ok();
    serde_json::from_str(output.lines().last().unwrap()).unwrap()
}

#[track_caller]
fn check_pi_like(agent: &str) {
    need!(has_node(), "node is not installed in a system directory");
    let seen = run_js_host("pi.mjs", agent);
    assert_eq!(seen["tools"], json!(TOOLS));
    assert_ne!(seen["before"]["block"], true, "{seen}");
    let shown = seen["after"]["content"][0]["text"]
        .as_str()
        .expect("a replacement");
    assert!(shown.contains("ctx_search") && shown.len() < 2_000, "{shown}");
    // The host's own prompt stays in front, and ours has a section where the host has sections (AG-3c).
    let host = "You are a coding agent.";
    let (own, ours) = if agent == "omp" {
        let prompt = &seen["started"]["systemPrompt"];
        (prompt[0].clone(), prompt[1].clone())
    } else {
        let plain = seen["plain"]["systemPrompt"].as_str().unwrap();
        assert!(plain.starts_with(host) && plain.contains("ctx_search"), "{plain}");
        assert_eq!(seen["started"], Value::Null, "nothing to add but the section");
        (json!(host), seen["sections"]["context-mode-rs"].clone())
    };
    assert_eq!(own, host);
    assert!(ours.as_str().unwrap().contains("ctx_search"), "{ours}");
    assert!(
        seen["run"]["content"].to_string().contains("from the extension"),
        "{seen}"
    );
    assert_eq!(seen["bridges"], 1, "one bridge per host process");
    assert_ne!(
        seen["orphaned"]["block"], true,
        "a dead bridge blocks the host: {seen}"
    );
    let again = seen["again"]["content"].to_string();
    assert!(
        again.contains("a second bridge"),
        "no new bridge at the next turn: {seen}"
    );
    assert_eq!(seen["left"], 0, "a reload leaves the bridge behind");
}

fn has_node() -> bool {
    Path::new("/usr/bin/node").exists() || Path::new("/usr/local/bin/node").exists()
}

// AG-3c, AG-4
#[test]
fn pi_extension_works_in_a_javascript_host() {
    check_pi_like("pi");
}

// AG-3c, AG-4
#[test]
fn omp_plugin_works_in_a_javascript_host() {
    check_pi_like("omp");
}

// AG-3c, AG-4
#[test]
fn opencode_plugin_works_in_a_javascript_host() {
    need!(has_node(), "node is not installed in a system directory");
    let seen = run_js_host("opencode.mjs", "opencode");
    assert_eq!(seen["tools"], json!(TOOLS));
    let shown = seen["after"]["output"].as_str().unwrap();
    assert!(shown.contains("ctx_search") && shown.len() < 2_000, "{shown}");
    assert_eq!(seen["after"]["metadata"]["kept"], "yes", "the metadata must stay");
    assert!(seen["run"].to_string().contains("from the extension"), "{seen}");
    assert_eq!(
        seen["exports"],
        json!({"server": "function", "setup": "function"})
    );
    let systems = seen["systems"].as_array().unwrap();
    assert_eq!(systems[0], systems[1], "the system message must be stable");
    assert!(
        systems[0].as_array().unwrap().len() <= 2,
        "one message next to the host's own: {seen}"
    );
}

// SU-6
#[test]
fn setup_without_a_terminal_needs_yes() {
    let world = World::new();
    pretend(&world, agents::by_id("claude-code"));
    let before = snapshot(&world.home);
    let output = world.run(&["setup", "--agents", "claude-code"]);
    assert_eq!(output.code, Some(2), "{}", output.out());
    assert!(
        (output.out() + &output.err()).contains("--yes"),
        "it must say why"
    );
    assert_eq!(before, snapshot(&world.home));
}

// SU-1
#[test]
fn dry_run_shows_the_change_and_writes_nothing() {
    let world = World::new();
    pretend(&world, agents::by_id("claude-code"));
    let before = snapshot(&world.home);
    let text = world.run(&["setup", "--dry-run", "--agents", "claude-code"]).ok();
    assert!(
        text.lines()
            .any(|l| l.starts_with('+') && l.contains("context-mode-rs")),
        "no diff: {text}"
    );
    assert_eq!(before, snapshot(&world.home));
}

// SU-1, SU-7
#[test]
fn list_tells_found_agents_from_missing_ones() {
    let world = World::new();
    pretend(&world, agents::by_id("gemini"));
    let text = world.run(&["setup", "--list"]).ok();
    for host in agents::ALL {
        assert!(text.contains(host.id()), "{} is missing in: {text}", host.id());
    }
    let line = |id: &str| text.lines().find(|l| l.contains(id)).unwrap().replace(id, "");
    assert_ne!(
        line("gemini").trim(),
        line("codex").trim(),
        "both lines say the same: {text}"
    );
}

// SU-7
#[test]
fn a_missing_agent_is_skipped() {
    let world = World::new();
    let text = world.run(&cli::setup(&["zcode"])).ok();
    assert!(text.to_lowercase().contains("skipped"), "{text}");
    assert!(!world.home.join(".zcode").exists());
}

// SU-1
#[test]
fn setup_reports_as_json() {
    let world = World::new();
    pretend(&world, agents::by_id("claude-code"));
    let text = world
        .run(&["setup", "--yes", "--json", "--agents", "claude-code,zcode"])
        .ok();
    let report: Value = serde_json::from_str(&text).expect("JSON only");
    let text = report.to_string();
    assert!(text.contains("claude-code") && text.contains("zcode"), "{text}");
    assert!(text.contains("skipped"), "{text}");
}

// SU-1
#[test]
fn print_shows_every_agents_entry_and_writes_nothing() {
    let world = World::new();
    let before = snapshot(&world.home);
    for host in agents::ALL {
        let text = world.run(&["setup", "--print", host.id()]).ok();
        assert!(
            text.contains(binary::path().to_str().unwrap()),
            "{}: {text}",
            host.id()
        );
    }
    assert_eq!(before, snapshot(&world.home));
}

// SU-3
#[test]
fn comments_order_and_foreign_entries_survive() {
    let world = World::new();
    pretend(&world, agents::by_id("vscode"));
    let mine = "{\n  // my servers\n  \"inputs\": [],\n  \"servers\": {\n    /* keep */\n    \"zeta\": { \"command\": \"zeta-server\", \"args\": [\"--fast\"] },\n    \"alpha\": { \"url\": \"http://127.0.0.1:1/mcp\" },\n  },\n}\n";
    let file = world.home_file(".config/Code/User/mcp.json", mine);
    world.run(&cli::setup(&["vscode"])).ok();
    let text = std::fs::read_to_string(&file).unwrap();
    for part in [
        "// my servers",
        "/* keep */",
        "zeta-server",
        "\"url\": \"http://127.0.0.1:1/mcp\"",
    ] {
        assert!(text.contains(part), "{part} is gone: {text}");
    }
    assert!(
        text.find("zeta").unwrap() < text.find("alpha").unwrap(),
        "the order changed: {text}"
    );
    let value = parse_jsonc(&text).expect("still valid");
    assert!(value["servers"]["context-mode-rs"].is_object(), "{text}");
}

// SU-3
#[test]
fn foreign_hooks_survive_setup_and_removal() {
    let world = World::new();
    pretend(&world, agents::by_id("claude-code"));
    let own = json!({
        "model": "opus",
        "permissions": {"allow": ["Bash(ls:*)"]},
        "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "/opt/mine", "timeout": 3}]}]},
    });
    let file = world.home_file(
        ".claude/settings.json",
        serde_json::to_string_pretty(&own).unwrap(),
    );
    let installed = set_up(&world, "claude-code");
    assert!(!installed.hooks.is_empty());
    let now: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(now["model"], "opus");
    assert_eq!(now["permissions"], own["permissions"]);
    assert!(
        now["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .contains(&own["hooks"]["PreToolUse"][0]),
        "{now}"
    );
}

// SU-3
#[test]
fn a_file_that_does_not_parse_is_never_written() {
    let world = World::new();
    pretend(&world, agents::by_id("claude-code"));
    world.home_file(".claude/settings.json", "{ \"hooks\": { oops");
    let before = snapshot(&world.home);
    let output = world.run(&cli::setup(&["claude-code"]));
    assert_ne!(output.code, Some(0), "{}", output.out());
    assert!(
        (output.out() + &output.err()).contains("settings.json"),
        "the report must name the file"
    );
    assert_eq!(before, snapshot(&world.home));
}

// SU-4
#[test]
fn a_symlinked_config_stays_a_symlink() {
    let world = World::new();
    pretend(&world, agents::by_id("codex"));
    let real = write(
        &world.home.join("dotfiles/codex.toml"),
        "# mine\nmodel = \"gpt-5.6-sol\"\n",
    );
    let link = world.home.join(".codex/config.toml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    world.run(&cli::setup(&["codex"])).ok();
    assert!(
        link.symlink_metadata().unwrap().is_symlink(),
        "the link was replaced"
    );
    let text = std::fs::read_to_string(&real).unwrap();
    assert!(text.starts_with("# mine\nmodel = \"gpt-5.6-sol\"\n"), "{text}");
    assert!(text.contains("[mcp_servers."), "{text}");
}

// SU-1
#[test]
fn a_failed_write_rolls_everything_back() {
    assert!(
        !set_up(&World::new(), "codex").hooks.is_empty(),
        "setup works without the obstacle"
    );
    let world = World::new();
    pretend(&world, agents::by_id("codex"));
    world.home_file(".codex/config.toml", "model = \"gpt-5.6-sol\"\n");
    // The hook file cannot be written, because a directory has its name.
    std::fs::create_dir_all(world.home.join(".codex/hooks.json")).unwrap();
    let before = snapshot(&world.home);
    let output = world.run(&cli::setup(&["codex"]));
    assert_ne!(output.code, Some(0), "{}", output.out());
    assert_eq!(
        before,
        snapshot(&world.home),
        "files changed although setup failed"
    );
}

// SU-1
#[test]
fn a_read_only_config_directory_changes_nothing() {
    assert!(
        !set_up(&World::new(), "gemini").hooks.is_empty(),
        "setup works without the obstacle"
    );
    let world = World::new();
    pretend(&world, agents::by_id("gemini"));
    let dir = world.home.join(".gemini");
    let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    let before = snapshot(&world.home);
    let output = world.run(&cli::setup(&["gemini"]));
    let after = snapshot(&world.home);
    mode(0o755);
    assert_ne!(output.code, Some(0), "{}", output.out());
    assert_eq!(before, after);
}

// SU-2
#[test]
fn removal_keeps_later_edits_of_the_user() {
    let world = World::new();
    let file = world.home_file(".claude/settings.json", "{\n  \"model\": \"opus\"\n}\n");
    set_up(&world, "claude-code");
    let mut now: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    now["theme"] = json!("dark");
    std::fs::write(&file, serde_json::to_string_pretty(&now).unwrap()).unwrap();
    world.run(&cli::remove(&["claude-code"])).ok();
    let left: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(left["model"], "opus");
    assert_eq!(left["theme"], "dark");
    assert!(scan(&world.home).hooks.is_empty());
    assert!(scan(&world.home).servers.is_empty());
}

// SU-5
#[test]
fn instruction_files_are_never_written() {
    let world = World::new();
    let files = [
        ".claude/CLAUDE.md",
        ".codex/AGENTS.md",
        ".gemini/GEMINI.md",
        ".qwen/QWEN.md",
        ".copilot/copilot-instructions.md",
        ".pi/agent/AGENTS.md",
        ".config/opencode/AGENTS.md",
        ".kiro/steering/rules.md",
    ];
    let paths = files.map(|f| world.home_file(f, "my own words\n"));
    let all: Vec<&str> = agents::ALL.iter().map(|h| h.id()).collect();
    for host in agents::ALL {
        pretend(&world, host);
    }
    world.run(&cli::setup(&all)).ok();
    for path in paths {
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "my own words\n",
            "{}",
            path.display()
        );
    }
    for name in ["CLAUDE.md", "AGENTS.md", "GEMINI.md", "QWEN.md"] {
        assert!(
            !world.project.join(name).exists(),
            "{name} appeared in the project"
        );
    }
}

// SU-1
#[test]
fn all_agents_together_install_and_remove_cleanly() {
    let world = World::new();
    for host in agents::ALL {
        pretend(&world, host);
    }
    let before = snapshot(&world.home);
    let all: Vec<&str> = agents::ALL.iter().map(|h| h.id()).collect();
    world.run(&cli::setup(&all)).ok();
    let installed = scan(&world.home);
    assert!(installed.servers.len() >= 8, "{:?}", installed.servers);
    assert!(installed.shims.len() >= 3, "{:?}", installed.shims);
    world.run(&cli::remove(&all)).ok();
    assert_eq!(before, snapshot(&world.home));
}

// AG-2 and the Copilot CLI row of section 10
#[test]
fn copilot_cli_and_vscode_share_one_hook_file() {
    let world = World::new();
    for agent in ["copilot-cli", "vscode"] {
        pretend(&world, agents::by_id(agent));
    }
    world.run(&cli::setup(&["copilot-cli", "vscode"])).ok();
    let installed = scan(&world.home);
    let shared = world.home.join(".copilot/hooks/context-mode-rs.json");
    assert!(
        installed.hooks.iter().all(|h| h.file == shared),
        "{:?}",
        installed.hooks
    );
    let mut events: Vec<&str> = installed.hooks.iter().map(|h| h.event.as_str()).collect();
    let count = events.len();
    events.sort_unstable();
    events.dedup();
    assert_eq!(events.len(), count, "an event fires twice: {:?}", installed.hooks);

    // The one command answers each agent in its own format.
    for agent in ["copilot-cli", "vscode"] {
        let host = agents::by_id(agent);
        let event = Event::Pre(Tool::Fetch("https://docs.example.test/".into()));
        let command = matching(host, &installed, &event);
        let output = run_entry(&world, host, &command, &event);
        assert!(
            host.effect(&event, &output).denied().contains("ctx_index"),
            "{agent}"
        );
    }
}

// SU-8, AG table: the user trusts the hooks in Codex, and setup says so
#[test]
fn codex_hooks_count_as_enabled_and_the_trust_step_is_explained() {
    let world = World::new();
    let file = world.home_file(
        ".codex/config.toml",
        "# my config\nmodel = \"gpt-5.6-sol\"\n\n[features]\nweb = true\n",
    );
    pretend(&world, agents::by_id("codex"));
    let shown = world.run(&cli::setup(&["codex"])).ok();
    let installed = scan(&world.home);
    assert!(shown.contains("/hooks"), "nothing about trust: {shown}");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(
        text.starts_with("# my config\n") && text.contains("web = true"),
        "{text}"
    );
    assert!(!text.contains("trust"), "only the user may trust hooks: {text}");
    let hooks = world.home.join(".codex/hooks.json");
    assert!(
        installed.hooks.iter().all(|h| h.file == hooks),
        "{:?}",
        installed.hooks
    );
    let report = tests_e2e::doctor::report(&mut Mcp::start(&world, "codex"));
    assert_eq!(
        report.row(&["| hooks"]).status,
        tests_e2e::doctor::Status::Pass,
        "{}",
        report.text
    );
}

// SU-8
#[test]
fn omp_never_touches_pi() {
    let world = World::new();
    set_up(&world, "omp");
    assert!(!world.home.join(".pi").exists());
    let mut bridge = Bridge::start(&world, "omp").0;
    bridge.call("ctx_upgrade", &world.project, "s", &json!({})).ok();
    assert!(!world.home.join(".pi").exists());
}

// HK-6, AG-1: the installed hook, not only the bare command, handles a large result
#[test]
fn the_installed_hook_replaces_a_large_result() {
    let world = World::new();
    let installed = set_up(&world, "claude-code");
    let host = agents::by_id("claude-code");
    let event = Event::post(Tool::shell("make"), text::log(30_000));
    let output = run_entry(&world, host, &matching(host, &installed, &event), &event);
    assert!(
        host.effect(&event, &output)
            .replaced()
            .contains("mcp__context-mode-rs__ctx_search")
    );
}

// SU-9: an agent may start the hook, the server and the bridge without our variable
#[test]
fn another_data_directory_is_part_of_every_entry() {
    let mut world = World::new();
    let elsewhere = world.outside("my data");
    world.set_env("CONTEXT_MODE_RS_HOME", elsewhere.to_str().unwrap());
    for host in agents::ALL {
        pretend(&world, host);
    }
    let ids: Vec<_> = agents::ALL.iter().map(|h| h.id()).collect();
    world.run(&cli::setup(&ids)).ok();
    world.unset_env("CONTEXT_MODE_RS_HOME");
    let installed = scan(&world.home);
    let quoted = elsewhere.to_str().unwrap();
    for hook in &installed.hooks {
        assert!(hook.command.contains(quoted), "{hook:?}");
    }
    for shim in &installed.shims {
        assert!(
            std::fs::read_to_string(shim).unwrap().contains(quoted),
            "{}",
            shim.display()
        );
    }

    let host = agents::by_id("claude-code");
    let mut claude = installed.clone();
    claude
        .hooks
        .retain(|h| h.file.starts_with(world.home.join(".claude")));
    let event = Event::post(Tool::shell("make"), text::log(30_000));
    let output = run_entry(&world, host, &matching(host, &claude, &event), &event);
    assert!(host.effect(&event, &output).replace.is_some());
    assert!(files_below(&elsewhere).iter().any(|f| f.ends_with("context.db")));
    assert!(!world.home.join(".context-mode-rs").exists());
}

// docs/bridge.md: a wrong version ends the conversation politely
#[test]
fn the_bridge_names_the_version_it_needs() {
    let world = World::new();
    let mut bridge = Bridge::spawn(&world, "pi");
    let reply = bridge.request(json!({"v": 99, "type": "hello", "host": "pi", "hostVersion": "1"}));
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(reply["error"].as_str().unwrap().contains('1'), "{reply}");
}

// docs/bridge.md: one bridge, several sessions and projects
#[test]
fn one_bridge_serves_two_projects() {
    let world = World::new();
    let other = world.outside("work/other");
    world.init_repo(&other);
    let (mut bridge, _) = Bridge::start(&world, "pi");
    let secret = json!({"content": "the walnut plan", "source": "plan"});
    bridge.call("ctx_index", &world.project, "a", &secret).ok();
    let query = json!({"queries": ["walnut"], "scope": "project"});
    bridge
        .call("ctx_search", &other, "b", &query)
        .ok()
        .lacks("the walnut plan");
    bridge
        .call("ctx_search", &world.project, "c", &query)
        .ok()
        .has("the walnut plan");
    let reply = bridge.request(json!({"type": "bye"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(world.stores().len() <= 2);
}

// docs/bridge.md: an unknown event is none of our business
#[test]
fn the_bridge_lets_unknown_events_continue() {
    let world = World::new();
    let (mut bridge, _) = Bridge::start(&world, "opencode");
    let effects = bridge.event("some.new.event", &world.project, "s", &json!({"x": 1}));
    bridge_effect(&effects).nothing();
}
