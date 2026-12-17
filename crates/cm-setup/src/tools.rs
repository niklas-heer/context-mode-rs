//! Which tool calls each agent's hooks listen to (AG-2).

use cm_core::AgentId;
use cm_core::agent::ReplaceScope;

struct Tools {
    /// Shell, read, search, fetch and edit tools.
    own: Vec<&'static str>,
    question: Vec<&'static str>,
    /// Names of the tools that a hook answers with `ask` (MC-5b). Empty when the agent cannot ask.
    confirm: Vec<String>,
    /// Pattern for tools of other MCP servers. `None` when their results cannot be replaced.
    foreign: Option<&'static str>,
}

/// Matcher for events before a tool runs.
pub fn before(agent: AgentId) -> String {
    let t = tools(agent);
    let own = t.own.into_iter().map(str::to_owned);
    any_of(own.chain(t.confirm))
}

/// Matcher for events after a tool ran. Question tools are here because an answer is a decision (HK-10).
pub fn after(agent: AgentId) -> String {
    let t = tools(agent);
    any_of(
        t.own
            .into_iter()
            .chain(t.question)
            .chain(t.foreign)
            .map(str::to_owned),
    )
}

/// Anchored, because an unanchored `Read` also matches `ReadMcpResource`.
fn any_of(names: impl Iterator<Item = String>) -> String {
    format!("^({})$", names.collect::<Vec<_>>().join("|"))
}

fn tools(agent: AgentId) -> Tools {
    let foreign = match agent {
        AgentId::Gemini => "mcp_.+",
        // Copilot names MCP tools `<server>-<tool>`. Its own tools have no hyphen.
        AgentId::CopilotCli | AgentId::VsCode => ".+-.+",
        _ => "mcp__.+",
    };
    let Ok(adapter) = cm_adapters::adapter(agent) else {
        return fallback(agent, foreign);
    };
    let p = adapter.profile();
    let groups = [
        p.shell_tools,
        p.read_tools,
        p.search_tools,
        p.fetch_tools,
        p.edit_tools,
    ];
    let mut own: Vec<&str> = Vec::new();
    for name in groups.concat() {
        if !own.contains(&name) {
            own.push(name);
        }
    }
    let confirm = ["ctx_purge", "ctx_upgrade"].map(|t| p.tool_name(t));
    Tools {
        own,
        question: p.question_tools.to_vec(),
        confirm: if p.capabilities.ask {
            confirm.to_vec()
        } else {
            Vec::new()
        },
        foreign: (p.capabilities.replace != ReplaceScope::None).then_some(foreign),
    }
}

/// The names from the public documentation of each agent, for a build whose adapter is missing.
fn fallback(agent: AgentId, foreign: &'static str) -> Tools {
    let (own, question): (&[&str], &[&str]) = match agent {
        AgentId::ClaudeCode => (
            &[
                "Bash",
                "Read",
                "Grep",
                "Glob",
                "WebFetch",
                "Edit",
                "Write",
                "NotebookEdit",
            ],
            &["AskUserQuestion"],
        ),
        AgentId::Codex => (&["Bash", "apply_patch", "Edit", "Write"], &[]),
        AgentId::Gemini => (
            &[
                "run_shell_command",
                "read_file",
                "read_many_files",
                "grep_search",
                "search_file_content",
                "glob",
                "web_fetch",
                "write_file",
                "replace",
            ],
            &["ask_user"],
        ),
        AgentId::Qwen => (
            &[
                "run_shell_command",
                "read_file",
                "grep_search",
                "glob",
                "web_fetch",
                "edit",
                "write_file",
            ],
            &["ask_user_question"],
        ),
        AgentId::CopilotCli | AgentId::VsCode => (
            &[
                "bash",
                "powershell",
                "view",
                "grep",
                "rg",
                "glob",
                "web_fetch",
                "edit",
                "create",
                "str_replace_editor",
                "apply_patch",
            ],
            &["ask_user"],
        ),
        AgentId::Kiro => (
            &[
                "execute_bash",
                "execute_pwsh",
                "read_file",
                "grep_search",
                "web_fetch",
                "fs_write",
                "fs_append",
                "str_replace",
                "delete_file",
            ],
            &[],
        ),
        AgentId::ZCode => (
            &["Bash", "Read", "Grep", "Glob", "WebFetch", "Edit", "Write"],
            &["AskUserQuestion"],
        ),
        AgentId::Pi | AgentId::Omp | AgentId::OpenCode => (&[], &[]),
    };
    let replaces = matches!(
        agent,
        AgentId::ClaudeCode | AgentId::Codex | AgentId::Gemini | AgentId::CopilotCli
    );
    let asks = matches!(agent, AgentId::ClaudeCode | AgentId::Qwen);
    let confirm = ["ctx_purge", "ctx_upgrade"].map(|t| format!("mcp__context-mode-rs__{t}"));
    Tools {
        own: own.to_vec(),
        question: question.to_vec(),
        confirm: if asks { confirm.to_vec() } else { Vec::new() },
        foreign: replaces.then_some(foreign),
    }
}
