//! The files that each agent reads, and our entries in them.

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::consts::{EXEC_TIMEOUT_MS, HOME_ENV, NAME};
use cm_core::text::shell_quote;
use cm_core::{AgentId, Error, Result};
use serde_json::{Value, json};

use crate::entry::{Entry, HookEntry};
use crate::json::{Keys, Part, Shape};
use crate::{shims, tools};

/// A hook that takes longer is stuck. The agent then continues without us.
const HOOK_TIMEOUT_S: u64 = 10;
/// Longer than our longest run, so that the agent does not give up first.
const TOOL_TIMEOUT_S: u64 = EXEC_TIMEOUT_MS / 1_000 + 60;

/// One file that holds entries of ours.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub path: PathBuf,
    pub content: Content,
    /// Nobody else writes to this file, so it goes away with our entries.
    pub owned: bool,
    /// Another agent reads the same file. It stays while that agent is set up.
    pub shared_with: Option<AgentId>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Json(Vec<Part>),
    /// `[<table>.context-mode-rs]`
    Toml {
        table: &'static str,
        entry: Entry,
    },
    /// The whole file.
    Text(String),
}

impl Target {
    fn json(path: PathBuf, parts: Vec<Part>) -> Self {
        Self {
            path,
            content: Content::Json(parts),
            owned: false,
            shared_with: None,
        }
    }

    fn owned(path: PathBuf, content: Content) -> Self {
        Self {
            path,
            content,
            owned: true,
            shared_with: None,
        }
    }
}

/// Directories of the agents, with the variables that move them.
pub struct Dirs<'a>(pub &'a Env);

impl Dirs<'_> {
    fn moved(&self, var: &str, default: &str) -> PathBuf {
        self.0
            .var(var)
            .map_or_else(|| self.0.home.join(default), PathBuf::from)
    }

    pub fn claude(&self) -> PathBuf {
        self.moved("CLAUDE_CONFIG_DIR", ".claude")
    }

    /// Claude Code's user MCP servers are next to its directory, unless that was moved.
    pub fn claude_state(&self) -> PathBuf {
        self.moved("CLAUDE_CONFIG_DIR", "").join(".claude.json")
    }

    pub fn codex(&self) -> PathBuf {
        self.moved("CODEX_HOME", ".codex")
    }

    pub fn gemini(&self) -> PathBuf {
        self.moved("GEMINI_CLI_HOME", "").join(".gemini")
    }

    pub fn qwen(&self) -> PathBuf {
        self.moved("QWEN_HOME", ".qwen")
    }

    pub fn copilot(&self) -> PathBuf {
        self.moved("COPILOT_HOME", ".copilot")
    }

    pub fn config(&self) -> PathBuf {
        self.moved("XDG_CONFIG_HOME", ".config")
    }

    /// The user profile of VS Code.
    pub fn vscode(&self) -> PathBuf {
        let base = if cfg!(target_os = "macos") {
            self.0.home.join("Library/Application Support")
        } else {
            self.config()
        };
        base.join("Code/User")
    }

    pub fn kiro(&self) -> PathBuf {
        self.0.home.join(".kiro")
    }

    pub fn zcode(&self) -> PathBuf {
        self.0.home.join(".zcode")
    }

    pub fn pi(&self) -> PathBuf {
        self.moved("PI_CODING_AGENT_DIR", ".pi/agent")
    }

    /// OMP reads the same variable as Pi. Pi's own directory stays out of reach (SU-8).
    pub fn omp(&self) -> PathBuf {
        let name = self.0.var("PI_CONFIG_DIR").unwrap_or(".omp");
        let default = self.0.home.join(name).join("agent");
        match self.0.var("PI_CODING_AGENT_DIR").map(PathBuf::from) {
            Some(dir) if !dir.starts_with(self.0.home.join(".pi")) => dir,
            _ => default,
        }
    }

    pub fn opencode(&self) -> PathBuf {
        self.config().join("opencode")
    }
}

pub fn copilot_hooks(dirs: &Dirs<'_>) -> PathBuf {
    dirs.copilot().join("hooks").join(format!("{NAME}.json"))
}

/// The files for one agent, with `binary` in every entry (AG-3).
pub fn targets(env: &Env, binary: &Path, agent: AgentId) -> Result<Vec<Target>> {
    let program = binary
        .to_str()
        // Our hooks are recognized by this name.
        .filter(|p| binary.is_absolute() && p.contains(NAME))
        .ok_or_else(|| {
            Error::invalid(format!(
                "{} cannot be written into a config file. Use an absolute UTF-8 path that contains {NAME}",
                binary.display()
            ))
        })?;
    let dirs = Dirs(env);
    let make = Maker { env, program, agent };
    Ok(match agent {
        AgentId::ClaudeCode => vec![
            Target::json(
                dirs.claude_state(),
                vec![make.server(&["mcpServers", NAME], Some("stdio"), json!({}))],
            ),
            Target::json(
                dirs.claude().join("settings.json"),
                vec![make.command_hooks(
                    Shape::Grouped,
                    "timeout",
                    HOOK_TIMEOUT_S,
                    &[
                        On::Always("SessionStart"),
                        On::Always("UserPromptSubmit"),
                        On::Before("PreToolUse"),
                        On::After("PostToolUse"),
                        On::After("PostToolUseFailure"),
                    ],
                )],
            ),
        ],
        AgentId::Codex => vec![
            Target {
                path: dirs.codex().join("config.toml"),
                content: Content::Toml {
                    table: "mcp_servers",
                    entry: make.server_entry(None, json!({"tool_timeout_sec": TOOL_TIMEOUT_S})),
                },
                owned: false,
                shared_with: None,
            },
            Target::json(
                dirs.codex().join("hooks.json"),
                vec![make.command_hooks(
                    Shape::Grouped,
                    "timeout",
                    HOOK_TIMEOUT_S,
                    &[
                        On::Always("SessionStart"),
                        On::Always("UserPromptSubmit"),
                        On::Before("PreToolUse"),
                        On::After("PostToolUse"),
                    ],
                )],
            ),
        ],
        AgentId::Gemini => make.extension(
            &dirs.gemini(),
            "gemini-extension.json",
            &[
                On::Always("SessionStart"),
                On::Always("BeforeAgent"),
                On::Before("BeforeTool"),
                On::After("AfterTool"),
                On::Always("PreCompress"),
            ],
        ),
        AgentId::Qwen => make.extension(
            &dirs.qwen(),
            "qwen-extension.json",
            &[
                On::Always("SessionStart"),
                On::Always("UserPromptSubmit"),
                On::Before("PreToolUse"),
                On::After("PostToolUse"),
                On::After("PostToolUseFailure"),
            ],
        ),
        AgentId::CopilotCli => vec![
            Target::json(
                dirs.copilot().join("mcp-config.json"),
                vec![make.server(
                    &["mcpServers", NAME],
                    Some("local"),
                    json!({"tools": ["*"], "timeout": TOOL_TIMEOUT_S * 1_000}),
                )],
            ),
            make.copilot_hooks(&dirs, AgentId::VsCode),
        ],
        AgentId::VsCode => vec![
            Target::json(
                dirs.vscode().join("mcp.json"),
                vec![make.server(&["servers", NAME], Some("stdio"), json!({}))],
            ),
            make.copilot_hooks(&dirs, AgentId::CopilotCli),
        ],
        AgentId::Kiro => vec![
            Target::json(
                dirs.kiro().join("settings/mcp.json"),
                vec![make.server(
                    &["mcpServers", NAME],
                    None,
                    json!({"timeout": TOOL_TIMEOUT_S * 1_000}),
                )],
            ),
            make.kiro_hooks(&dirs),
        ],
        AgentId::ZCode => vec![make.zcode(&dirs)],
        AgentId::Pi => vec![Target::owned(
            extension_dir(&dirs.pi()).join("index.js"),
            Content::Text(shims::pi(program, env.var(HOME_ENV))),
        )],
        AgentId::Omp => vec![
            Target::owned(
                extension_dir(&dirs.omp()).join("index.js"),
                Content::Text(shims::omp(program, env.var(HOME_ENV))),
            ),
            // OMP also imports the MCP servers of Claude Code and Codex. Without this it would offer our tools twice.
            Target::json(
                dirs.omp().join("mcp.json"),
                vec![Part::Item {
                    at: &["disabledServers"],
                    value: NAME,
                }],
            ),
        ],
        AgentId::OpenCode => vec![Target::owned(
            dirs.opencode().join("plugins").join(format!("{NAME}.js")),
            Content::Text(shims::opencode(program, env.var(HOME_ENV))),
        )],
    })
}

fn extension_dir(agent_dir: &Path) -> PathBuf {
    agent_dir.join("extensions").join(NAME)
}

/// When a hook runs.
#[derive(Clone, Copy)]
enum On {
    Always(&'static str),
    Before(&'static str),
    After(&'static str),
}

struct Maker<'a> {
    env: &'a Env,
    program: &'a str,
    agent: AgentId,
}

impl Maker<'_> {
    fn server(&self, at: Keys, kind: Option<&str>, defaults: Value) -> Part {
        Part::Object {
            at,
            entry: self.server_entry(kind, defaults),
        }
    }

    fn server_entry(&self, kind: Option<&str>, defaults: Value) -> Entry {
        let mut args = vec!["mcp", "--agent", self.agent.as_str()];
        // VS Code starts a user-level server in the home directory. It fills in this variable.
        if self.agent == AgentId::VsCode {
            args.extend(["--workspace", "${workspaceFolder}"]);
        }
        // Some agents start MCP servers with a short list of variables. The server would then use another store than
        // the hooks.
        args.extend(
            self.env
                .var(HOME_ENV)
                .into_iter()
                .flat_map(|home| ["--home", home]),
        );
        let fixed = json!({"command": self.program, "args": args});
        let mut entry = Entry::new(json!({}), defaults);
        entry.fixed.extend(kind.map(|k| ("type".to_owned(), json!(k))));
        entry.fixed.extend(Entry::new(fixed, json!({})).fixed);
        entry
    }

    /// The command as the agent's shell reads it.
    fn hook_line(&self, agent: AgentId) -> String {
        let home = self.env.var(HOME_ENV);
        let home = home.map_or_else(String::new, |home| format!(" --home {}", shell_quote(home)));
        format!("{} hook --agent {agent}{home}", shell_quote(self.program))
    }

    fn hooks(&self, events: &[On], handler: impl Fn(&'static str) -> Entry) -> Vec<HookEntry> {
        hooks_of(&[self.agent], events, handler)
    }

    fn command_hooks(&self, shape: Shape, unit: &str, timeout: u64, events: &[On]) -> Part {
        let handler = |_| {
            Entry::new(
                json!({"type": "command", "command": self.hook_line(self.agent)}),
                json!({unit: timeout}),
            )
        };
        Part::Hooks {
            at: &["hooks"],
            shape,
            wanted: self.hooks(events, handler),
        }
    }

    /// Gemini CLI and Qwen Code: an extension with the server and the hooks. Timeouts in milliseconds (AG-3b).
    fn extension(&self, agent_dir: &Path, manifest: &str, events: &[On]) -> Vec<Target> {
        let dir = extension_dir(agent_dir);
        let about = Entry::new(
            json!({
                "name": NAME,
                "version": env!("CARGO_PKG_VERSION"),
                "description": "Keeps long tool output out of the context window",
            }),
            json!({}),
        );
        let parts = vec![
            Part::Frame {
                at: &[],
                entry: about,
            },
            self.server(&["mcpServers", NAME], None, json!({})),
        ];
        let hooks = self.command_hooks(Shape::Grouped, "timeout", HOOK_TIMEOUT_S * 1_000, events);
        vec![
            Target::owned(dir.join(manifest), Content::Json(parts)),
            Target::owned(dir.join("hooks/hooks.json"), Content::Json(vec![hooks])),
        ]
    }

    /// One file for Copilot CLI and VS Code, so that a hook never fires twice. The entry names Copilot CLI for both.
    fn copilot_hooks(&self, dirs: &Dirs<'_>, other: AgentId) -> Target {
        let events = [
            On::Always("sessionStart"),
            On::Always("userPromptSubmitted"),
            On::Before("preToolUse"),
            On::After("postToolUse"),
            On::After("postToolUseFailure"),
            On::Always("preCompact"),
        ];
        // Copilot refuses the tool call when a hook before it fails. That must not happen when our binary is gone.
        let line = format!("{} || true", self.hook_line(AgentId::CopilotCli));
        let handler = |_| {
            Entry::new(
                json!({"type": "command", "command": line}),
                json!({"timeoutSec": HOOK_TIMEOUT_S}),
            )
        };
        let parts = vec![
            Part::Frame {
                at: &[],
                entry: Entry::new(json!({"version": 1}), json!({})),
            },
            Part::Hooks {
                at: &["hooks"],
                shape: Shape::Flat,
                wanted: hooks_of(&[AgentId::CopilotCli, AgentId::VsCode], &events, handler),
            },
        ];
        Target {
            shared_with: Some(other),
            ..Target::owned(copilot_hooks(dirs), Content::Json(parts))
        }
    }

    fn kiro_hooks(&self, dirs: &Dirs<'_>) -> Target {
        let events = [
            On::Always("SessionStart"),
            On::Always("UserPromptSubmit"),
            On::Before("PreToolUse"),
            On::After("PostToolUse"),
        ];
        let line = self.hook_line(self.agent);
        let handler = |event: &'static str| {
            Entry::new(
                json!({
                    "name": format!("{NAME} {event}"),
                    "trigger": event,
                    "action": {"type": "command", "command": line},
                }),
                json!({"timeout": HOOK_TIMEOUT_S, "enabled": true}),
            )
        };
        let parts = vec![
            Part::Frame {
                at: &[],
                entry: Entry::new(json!({"version": "v1"}), json!({})),
            },
            Part::Hooks {
                at: &["hooks"],
                shape: Shape::List,
                wanted: self.hooks(&events, handler),
            },
        ];
        let path = dirs.kiro().join("hooks").join(format!("{NAME}.json"));
        Target::owned(path, Content::Json(parts))
    }

    /// ZCode keeps servers and hooks in one file and starts hooks without a shell.
    fn zcode(&self, dirs: &Dirs<'_>) -> Target {
        let events = [
            On::Always("SessionStart"),
            On::Always("UserPromptSubmit"),
            On::Before("PreToolUse"),
            On::After("PostToolUse"),
            On::After("PostToolUseFailure"),
        ];
        let mut args = vec!["hook", "--agent", self.agent.as_str()];
        args.extend(
            self.env
                .var(HOME_ENV)
                .into_iter()
                .flat_map(|home| ["--home", home]),
        );
        let handler = |_| {
            Entry::new(
                json!({
                    "type": "process",
                    "command": self.program,
                    "args": args,
                }),
                json!({"timeoutMs": HOOK_TIMEOUT_S * 1_000}),
            )
        };
        let parts = vec![
            self.server(
                &["mcp", "servers", NAME],
                Some("stdio"),
                json!({"timeoutMs": TOOL_TIMEOUT_S * 1_000}),
            ),
            Part::Frame {
                at: &["hooks"],
                entry: Entry::new(json!({}), json!({"enabled": true})),
            },
            Part::Hooks {
                at: &["hooks", "events"],
                shape: Shape::Grouped,
                wanted: self.hooks(&events, handler),
            },
        ];
        Target::json(dirs.zcode().join("cli/config.json"), parts)
    }
}

fn hooks_of(agents: &[AgentId], events: &[On], handler: impl Fn(&'static str) -> Entry) -> Vec<HookEntry> {
    let profiles: Vec<_> = agents.iter().map(|a| cm_adapters::profile(*a)).collect();
    events
        .iter()
        .map(|on| {
            let (event, matcher) = match *on {
                On::Always(e) => (e, None),
                On::Before(e) => (e, Some(tools::before(&profiles))),
                On::After(e) => (e, Some(tools::after(&profiles))),
            };
            HookEntry {
                event,
                matcher,
                handler: handler(event),
            }
        })
        .collect()
}
