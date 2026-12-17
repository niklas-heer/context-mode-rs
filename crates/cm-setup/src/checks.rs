//! Doctor rows about one agent (DR-2).

use std::path::{Path, PathBuf};

use cm_core::consts::NAME;
use cm_core::ops::Check;
use cm_core::text::first_line;
use cm_core::{AgentId, Result};
use serde_json::Value;

use crate::agents::{Content, Dirs, Target};
use crate::entry::{command_line, names_the_original};
use crate::json::{self, Part, lookup};
use crate::{Setup, files, probe, toml};

/// A hook that needs longer than this slows every tool call down visibly.
const SLOW_MS: u128 = 100;

pub fn run(setup: &Setup, agent: AgentId) -> Vec<Check> {
    let targets = match setup.targets(agent) {
        Ok(t) => t,
        Err(e) => {
            let fix = format!("Move the binary and run `{NAME} setup --agents {agent}`");
            return vec![Check::fail("host-config", e.message(), fix)];
        }
    };
    let in_process = matches!(agent, AgentId::Pi | AgentId::Omp | AgentId::OpenCode);
    let probed = if agent == AgentId::VsCode {
        AgentId::CopilotCli
    } else {
        agent
    };
    let mut out = vec![entry_row(setup, agent, &targets)];
    if !in_process {
        out.push(hooks_row(setup, agent, &targets));
    }
    out.push(round_trip_row(setup, probed, in_process));
    out.push(double_row(setup, agent));
    out
}

fn setup_fix(agent: AgentId) -> String {
    format!("Run `{NAME} setup --agents {agent}`")
}

/// The MCP server entry, or the extension file for agents that load JavaScript.
fn entry_row(setup: &Setup, agent: AgentId, targets: &[Target]) -> Check {
    const ID: &str = "host-config";
    let Some(target) = targets.first() else {
        return Check::fail(ID, "nothing is known about this agent", setup_fix(agent));
    };
    let place = target.path.display();
    let text = match files::read(&target.path) {
        Ok(Some(text)) => text,
        Ok(None) => return Check::fail(ID, format!("{place} does not exist"), setup_fix(agent)),
        Err(e) => return Check::fail(ID, e.message(), format!("Repair {place}")),
    };
    let entry = match server_of(target, &text) {
        Ok(Some(entry)) => entry,
        Ok(None) => return Check::fail(ID, format!("{place} has no entry of ours"), setup_fix(agent)),
        Err(e) => return Check::fail(ID, format!("{place}: {}", e.message()), format!("Repair {place}")),
    };
    if lookup(&entry, &["enabled"]) == false || lookup(&entry, &["disabled"]) == true {
        let fix = "Enable the server in the agent";
        return Check::fail(ID, format!("the server is switched off in {place}"), fix);
    }
    let program = lookup(&entry, &["command"]).as_str().unwrap_or_default();
    if !Path::new(program).is_file() {
        return Check::fail(
            ID,
            format!("{place} names {program}, which does not exist"),
            setup_fix(agent),
        );
    }
    if Path::new(program) != setup.binary {
        return Check::warn(
            ID,
            format!("{place} names {program}, and this is {}", setup.binary.display()),
        );
    }
    match setup.plan(agent) {
        Ok(plan) if plan.files.is_empty() => Check::pass(ID, place.to_string()),
        Ok(_) => Check::warn(
            ID,
            format!("the entries are from another version. Run `{NAME} upgrade`"),
        ),
        Err(e) => Check::fail(ID, e.message(), "Repair the file"),
    }
}

/// The data directory that the entry in place names.
pub(crate) fn home_of(targets: &[Target]) -> Option<String> {
    let target = targets.first()?;
    let text = files::read(&target.path).ok()??;
    let entry = server_of(target, &text).ok()??;
    let mut args = entry.get("args")?.as_array()?.iter().filter_map(Value::as_str);
    args.find(|a| *a == "--home")?;
    args.next().map(str::to_owned)
}

/// The entry that starts us. For an extension, an object with the program and the arguments it names.
fn server_of(target: &Target, text: &str) -> Result<Option<Value>> {
    Ok(match &target.content {
        Content::Json(parts) => {
            let file = json::parse(text)?;
            parts.iter().find_map(|p| match p {
                Part::Object { at, .. } => Some(lookup(&file, at).clone()).filter(Value::is_object),
                _ => None,
            })
        }
        Content::Toml { table, .. } => toml::get(text, &[table, NAME])?,
        Content::Text(_) => {
            let constant = |start: &str| {
                let line = text
                    .lines()
                    .find_map(|l| l.strip_prefix(start)?.strip_suffix(';'));
                line.and_then(|v| serde_json::from_str::<Value>(v).ok())
            };
            let args = constant("const ARGS = ").unwrap_or_default();
            constant("const PROGRAM = ").map(|program| serde_json::json!({"command": program, "args": args}))
        }
    })
}

fn hooks_row(setup: &Setup, agent: AgentId, targets: &[Target]) -> Check {
    const ID: &str = "hooks";
    let found = targets.iter().find_map(|t| match &t.content {
        Content::Json(parts) => parts.iter().find_map(|p| match p {
            Part::Hooks { at, shape, wanted } => Some((&t.path, *at, *shape, wanted)),
            _ => None,
        }),
        _ => None,
    });
    let Some((path, at, shape, wanted)) = found else {
        return Check::fail(ID, "this agent has no hooks", setup_fix(agent));
    };
    let place = path.display();
    let ours = match files::read(path) {
        Ok(text) => json::our_hooks(&text.unwrap_or_default(), at, shape),
        Err(e) => Err(e),
    };
    let ours = match ours {
        Ok(ours) => ours,
        Err(e) => return Check::fail(ID, format!("{place}: {}", e.message()), format!("Repair {place}")),
    };
    let missing: Vec<_> = wanted
        .iter()
        .map(|w| w.event)
        .filter(|w| !ours.iter().any(|(event, _)| event == w))
        .collect();
    if !missing.is_empty() {
        let detail = format!("{place} has no hook for {}", missing.join(", "));
        return Check::fail(ID, detail, setup_fix(agent));
    }
    if let Some(gone) = ours.iter().find_map(|(_, handler)| missing_program(handler)) {
        let detail = format!("{place} starts {gone}, which does not exist");
        return Check::fail(ID, detail, setup_fix(agent));
    }
    if let Some((file, key)) = hooks_switch(setup, agent) {
        let detail = format!("hooks are switched off by `{key}` in {}", file.display());
        return Check::fail(ID, detail, format!("Change `{key}` in {}", file.display()));
    }
    let note = if agent == AgentId::Codex {
        ". Codex runs them after you trust them with /hooks"
    } else {
        ""
    };
    Check::pass(ID, format!("{} events in {place}{note}", wanted.len()))
}

/// The program that a handler of ours starts, when there is no such file. Setup writes it with its whole path.
fn missing_program(handler: &Value) -> Option<String> {
    // Kiro has the command one level deeper.
    let line = handler
        .get("action")
        .unwrap_or(handler)
        .get("command")?
        .as_str()?;
    let program = match line.strip_prefix('\'') {
        Some(quoted) => quoted.split('\'').next()?,
        None => line.split(' ').next()?,
    };
    (program.starts_with('/') && !Path::new(program).exists()).then(|| program.to_owned())
}

/// The setting that turns all hooks off, when it does.
fn hooks_switch(setup: &Setup, agent: AgentId) -> Option<(PathBuf, &'static str)> {
    let dirs = Dirs(&setup.env);
    let switches: Vec<(PathBuf, &'static str, bool)> = match agent {
        AgentId::ClaudeCode => vec![(dirs.claude().join("settings.json"), "disableAllHooks", true)],
        AgentId::Codex => {
            // Hooks are on when the key is absent (SU-8).
            let path = dirs.codex().join("config.toml");
            let text = files::read(&path).ok()??;
            return ["hooks", "codex_hooks"]
                .into_iter()
                .find(|key| toml::get(&text, &["features", key]).ok().flatten() == Some(Value::Bool(false)))
                .map(|key| (path, key));
        }
        AgentId::Gemini => vec![(dirs.gemini().join("settings.json"), "hooksConfig.enabled", false)],
        AgentId::Qwen => vec![(dirs.qwen().join("settings.json"), "disableAllHooks", true)],
        AgentId::CopilotCli | AgentId::VsCode => ["config.json", "settings.json"]
            .map(|f| (dirs.copilot().join(f), "disableAllHooks", true))
            .into(),
        AgentId::ZCode => vec![(dirs.zcode().join("cli/config.json"), "hooks.enabled", false)],
        AgentId::Kiro | AgentId::Pi | AgentId::Omp | AgentId::OpenCode => Vec::new(),
    };
    switches.into_iter().find_map(|(path, key, off)| {
        let file = load(&path)?;
        let at: Vec<&str> = key.split('.').collect();
        (lookup(&file, &at) == &Value::Bool(off)).then_some((path, key))
    })
}

fn round_trip_row(setup: &Setup, agent: AgentId, in_process: bool) -> Check {
    const ID: &str = "hook-round-trip";
    match probe::round_trip(setup, agent, in_process) {
        Ok(answer) => {
            let complaint = answer.complaint.trim();
            let time = format!("{:.1} ms", answer.time.as_secs_f64() * 1_000.0);
            if !complaint.is_empty() {
                Check::warn(ID, format!("{time}, and it said: {}", first_line(complaint)))
            } else if answer.time.as_millis() > SLOW_MS {
                Check::warn(ID, format!("{time}, expected under 10 ms"))
            } else {
                Check::pass(ID, time)
            }
        }
        Err(e) => Check::fail(
            ID,
            e.message(),
            format!("Reinstall {NAME} and run `{NAME} doctor` again"),
        ),
    }
}

/// Two programs that answer the same hook, or the same one twice, disturb each other.
fn double_row(setup: &Setup, agent: AgentId) -> Check {
    const ID: &str = "double-registration";
    let found = rivals(setup, agent);
    if found.is_empty() {
        return Check::pass(ID, "no other registration found");
    }
    Check {
        fix: Some("Remove all but one of them".to_owned()),
        ..Check::warn(ID, found.join("; "))
    }
}

fn rivals(setup: &Setup, agent: AgentId) -> Vec<String> {
    let dirs = Dirs(&setup.env);
    let mut out = Rivals(Vec::new());
    match agent {
        AgentId::ClaudeCode => {
            let settings = dirs.claude().join("settings.json");
            out.server(&dirs.claude_state(), "mcpServers");
            out.hooks(&settings);
            out.plugins(&settings, "enabledPlugins");
        }
        AgentId::Codex => {
            out.hooks(&dirs.codex().join("hooks.json"));
            let config = dirs.codex().join("config.toml");
            let text = files::read(&config).ok().flatten().unwrap_or_default();
            for (table, what) in [("mcp_servers", "server"), ("plugins", "plugin")] {
                let table = toml::get(&text, &[table]).ok().flatten().unwrap_or_default();
                out.keys(&config, &table, what);
            }
        }
        AgentId::Gemini | AgentId::Qwen => {
            let dir = if agent == AgentId::Gemini {
                dirs.gemini()
            } else {
                dirs.qwen()
            };
            out.directory(&dir.join("extensions/context-mode"));
            out.server(&dir.join("settings.json"), "mcpServers");
            out.hooks(&dir.join("settings.json"));
        }
        AgentId::CopilotCli | AgentId::VsCode => {
            out.server(&dirs.copilot().join("mcp-config.json"), "mcpServers");
            out.server(&dirs.vscode().join("mcp.json"), "servers");
            out.other_hook_files(&dirs.copilot().join("hooks"));
        }
        AgentId::Kiro => {
            out.server(&dirs.kiro().join("settings/mcp.json"), "mcpServers");
            out.other_hook_files(&dirs.kiro().join("hooks"));
        }
        AgentId::ZCode => {
            let config = dirs.zcode().join("cli/config.json");
            if let Some(file) = load(&config) {
                out.keys(&config, lookup(&file, &["mcp", "servers"]), "server");
            }
            out.hooks(&config);
        }
        AgentId::Pi => {
            out.directory(&dirs.pi().join("extensions/context-mode"));
            out.plugins(&dirs.pi().join("settings.json"), "packages");
        }
        AgentId::Omp => {
            out.directory(&dirs.omp().join("extensions/context-mode"));
            out.directory(&dirs.omp().join("../plugins/node_modules/context-mode"));
            out.server(&dirs.omp().join("mcp.json"), "mcpServers");
        }
        AgentId::OpenCode => {
            for name in ["opencode.json", "opencode.jsonc"] {
                let config = dirs.opencode().join(name);
                out.server(&config, "mcp");
                out.plugins(&config, "plugin");
                out.plugins(&config, "plugins");
            }
        }
    }
    out.0
}

struct Rivals(Vec<String>);

impl Rivals {
    fn add(&mut self, what: &str, name: &str, path: &Path) {
        let row = format!("{what} `{name}` in {}", path.display());
        if !self.0.contains(&row) {
            self.0.push(row);
        }
    }

    fn keys(&mut self, path: &Path, table: &Value, what: &str) {
        for (name, value) in table.as_object().into_iter().flatten() {
            let plugin_of_ours = what == "plugin" && name.starts_with(NAME);
            if (names_the_original(name) || plugin_of_ours) && value != &Value::Bool(false) {
                self.add(what, name, path);
            }
        }
    }

    fn server(&mut self, path: &Path, key: &str) {
        if let Some(file) = load(path) {
            self.keys(path, lookup(&file, &[key]), "server");
        }
    }

    /// A table `{"name": true}` or a list of names.
    fn plugins(&mut self, path: &Path, key: &str) {
        let Some(file) = load(path) else { return };
        self.keys(path, lookup(&file, &[key]), "plugin");
        for item in lookup(&file, &[key]).as_array().into_iter().flatten() {
            let name = item.as_str().or_else(|| lookup(item, &["source"]).as_str());
            if let Some(name) = name.filter(|n| n.contains("context-mode")) {
                self.add("plugin", name, path);
            }
        }
    }

    fn hooks(&mut self, path: &Path) {
        if let Some(file) = load(path) {
            self.commands(path, lookup(&file, &["hooks"]));
        }
    }

    /// Commands at any depth, because the shapes differ between agents.
    fn commands(&mut self, path: &Path, value: &Value) {
        let line = command_line(value);
        if names_the_original(&line) {
            self.add("hook", &line, path);
        }
        match value {
            Value::Array(items) => items.iter().for_each(|v| self.commands(path, v)),
            Value::Object(fields) => fields.values().for_each(|v| self.commands(path, v)),
            _ => {}
        }
    }

    /// Hook files in a directory where each program has its own.
    fn other_hook_files(&mut self, dir: &Path) {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        files.sort();
        for path in files {
            self.hooks(&path);
        }
    }

    fn directory(&mut self, dir: &Path) {
        if dir.exists() {
            self.0.push(format!("extension {}", dir.display()));
        }
    }
}

/// A file that does not parse is reported by the rows about our own entries.
fn load(path: &Path) -> Option<Value> {
    json::parse(&files::read(path).ok()??).ok()
}
