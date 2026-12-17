//! Where each agent keeps its project, session, memory and instructions.

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::agent::AgentProfile;
use cm_core::error::Code;
use cm_core::project::{Project, is_checkout};
use cm_core::{AgentId, Error, Result};

/// The agent's directory in the user's home.
pub(crate) fn config_dir(agent: AgentId, env: &Env) -> PathBuf {
    let from = |name: &str, default: &str| {
        env.var(name)
            .map_or_else(|| env.home.join(default), PathBuf::from)
    };
    match agent {
        AgentId::ClaudeCode => from("CLAUDE_CONFIG_DIR", ".claude"),
        AgentId::Codex => from("CODEX_HOME", ".codex"),
        AgentId::Gemini => env.home.join(".gemini"),
        AgentId::Qwen => env.home.join(".qwen"),
        AgentId::CopilotCli => from("COPILOT_HOME", ".copilot"),
        AgentId::VsCode if cfg!(target_os = "macos") => {
            env.home.join("Library/Application Support/Code/User")
        }
        AgentId::VsCode => from("XDG_CONFIG_HOME", ".config").join("Code/User"),
        AgentId::Kiro => env.home.join(".kiro"),
        AgentId::ZCode => env.home.join(".zcode"),
        AgentId::Pi => from("PI_CODING_AGENT_DIR", ".pi/agent"),
        AgentId::Omp => env.home.join(".omp/agent"),
        AgentId::OpenCode => from("XDG_CONFIG_HOME", ".config").join("opencode"),
    }
}

/// `dir` and its parents up to the root of the checkout. Never the home directory or above it.
pub(crate) fn project_dirs<'a>(dir: &'a Path, home: &'a Path) -> impl Iterator<Item = &'a Path> {
    let mut done = false;
    dir.ancestors().take_while(move |d| {
        let stop = done || home.starts_with(d);
        done = is_checkout(d);
        !stop
    })
}

/// The variable that names the project directory, for agents that have one.
pub(crate) fn project_variable(agent: AgentId) -> Option<&'static str> {
    match agent {
        AgentId::ClaudeCode => Some("CLAUDE_PROJECT_DIR"),
        AgentId::ZCode => Some("ZCODE_PROJECT_DIR"),
        _ => None,
    }
}

/// One named source per agent (SQ-3). Setup writes the flag only for agents that fill it in.
pub(crate) fn server_cwd(agent: &AgentProfile, env: &Env, flag: Option<&Path>) -> Result<PathBuf> {
    let missing = |what: &str| {
        let fix = format!(
            "{} did not give {what}. Run `context-mode-rs setup` again",
            agent.label
        );
        Err(Error::new(Code::NoProject, fix))
    };
    if let Some(dir) = flag {
        // An agent that does not know the placeholder passes it on as it is.
        return if dir.is_absolute() {
            Ok(dir.to_path_buf())
        } else {
            missing("an absolute path for --workspace")
        };
    }
    match (
        agent.id,
        project_variable(agent.id).and_then(|name| env.var(name)),
    ) {
        (_, Some(dir)) => Ok(PathBuf::from(dir)),
        (AgentId::ClaudeCode, None) => missing("CLAUDE_PROJECT_DIR"),
        (AgentId::VsCode, None) => missing("--workspace"),
        _ => Ok(env.cwd.clone()),
    }
}

pub(crate) fn server_session(agent: AgentId, env: &Env) -> Option<String> {
    let name = match agent {
        AgentId::ClaudeCode => "CLAUDE_CODE_SESSION_ID",
        AgentId::ZCode => "ZCODE_SESSION_ID",
        _ => return None,
    };
    env.var(name).map(str::to_owned)
}

/// Existing files only, sorted.
pub(crate) fn memory_files(agent: AgentId, env: &Env, worktree: &Path) -> Vec<PathBuf> {
    let config = config_dir(agent, env);
    let mut files: Vec<PathBuf> = match agent {
        AgentId::ClaudeCode => vec![config.join("CLAUDE.md"), worktree.join("CLAUDE.md")],
        AgentId::Gemini => vec![config.join("GEMINI.md"), worktree.join("GEMINI.md")],
        AgentId::Qwen => vec![config.join("QWEN.md"), worktree.join("QWEN.md")],
        AgentId::CopilotCli => vec![
            config.join("copilot-instructions.md"),
            worktree.join(".github/copilot-instructions.md"),
        ],
        AgentId::VsCode => vec![worktree.join(".github/copilot-instructions.md")],
        _ => vec![config.join("AGENTS.md"), worktree.join("AGENTS.md")],
    };
    let dirs = match agent {
        AgentId::ClaudeCode => vec![claude_memory_dir(&config, worktree)],
        AgentId::Codex => vec![config.join("memories")],
        AgentId::Kiro => vec![config.join("steering"), worktree.join(".kiro/steering")],
        _ => Vec::new(),
    };
    for dir in dirs {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let markdown = entries
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "md"));
        files.extend(markdown);
    }
    files.retain(|f| f.is_file());
    files.sort();
    files.dedup();
    files
}

/// All worktrees of a repository share the directory named after its main checkout.
fn claude_memory_dir(config: &Path, worktree: &Path) -> PathBuf {
    let main = Project::resolve(worktree, config)
        .ok()
        .and_then(|p| p.git_common_dir?.parent().map(Path::to_path_buf));
    let main = main.unwrap_or_else(|| worktree.to_path_buf());
    let name: String = main
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    config.join("projects").join(name).join("memory")
}

const INSTRUCTION_DIRS: [&str; 10] = [
    "skills",
    "rules",
    "agents",
    "commands",
    "prompts",
    "steering",
    "instructions",
    "extensions",
    "plugins",
    "output-styles",
];

/// Existing directories with instructions or skills. A skill that is a link also counts under its real path.
pub(crate) fn instruction_roots(agent: AgentId, env: &Env, worktree: &Path) -> Vec<PathBuf> {
    let project = match agent {
        AgentId::ClaudeCode => ".claude",
        AgentId::Codex => ".codex",
        AgentId::Gemini => ".gemini",
        AgentId::Qwen => ".qwen",
        AgentId::CopilotCli | AgentId::VsCode => ".github",
        AgentId::Kiro => ".kiro",
        AgentId::ZCode => ".zcode",
        AgentId::Pi => ".pi",
        AgentId::Omp => ".omp",
        AgentId::OpenCode => ".opencode",
    };
    let shared = [worktree.join(".agents"), env.home.join(".agents")];
    let own = [worktree.join(project), config_dir(agent, env)];
    let mut roots = Vec::new();
    for base in own.into_iter().chain(shared) {
        for name in INSTRUCTION_DIRS {
            let dir = base.join(name);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let links = entries.flatten().map(|e| e.path()).filter(|p| p.is_symlink());
            roots.extend(links.filter_map(|p| p.canonicalize().ok()).filter(|p| p.is_dir()));
            roots.extend(dir.canonicalize().ok());
            roots.push(dir);
        }
    }
    roots.sort();
    roots.dedup();
    roots
}
