//! The eleven agents: names and abilities (AG-1). Data only. The formats are described in `docs/adapters.md`.

use cm_core::AgentId;
use cm_core::agent::{AgentProfile, Capabilities, CompactionDelivery, ReplaceScope};

/// Everything off. Rows name what their agent can do.
const NOTHING: Capabilities = Capabilities {
    replace: ReplaceScope::None,
    deny: true,
    ask: false,
    rewrite: false,
    inject: true,
    compaction: CompactionDelivery::SessionStart,
};

pub(crate) const CLAUDE_CODE: AgentProfile = AgentProfile {
    id: AgentId::ClaudeCode,
    label: "Claude Code",
    tool_prefix: "mcp__context-mode-rs__",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        ask: true,
        ..NOTHING
    },
    shell_tools: &["Bash", "PowerShell"],
    read_tools: &["Read"],
    search_tools: &["Grep", "Glob"],
    fetch_tools: &["WebFetch"],
    edit_tools: &["Edit", "Write", "MultiEdit", "NotebookEdit"],
    question_tools: &["AskUserQuestion"],
    in_process: false,
};

const CODEX: AgentProfile = AgentProfile {
    id: AgentId::Codex,
    label: "Codex",
    tool_prefix: "mcp__context_mode_rs__",
    capabilities: Capabilities {
        replace: ReplaceScope::McpOnly,
        rewrite: true,
        ..NOTHING
    },
    shell_tools: &["Bash"],
    read_tools: &[],
    search_tools: &[],
    fetch_tools: &[],
    edit_tools: &["apply_patch"],
    question_tools: &["request_user_input"],
    in_process: false,
};

const GEMINI: AgentProfile = AgentProfile {
    id: AgentId::Gemini,
    label: "Gemini CLI",
    tool_prefix: "mcp_context-mode-rs_",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        compaction: CompactionDelivery::NextPrompt,
        ..NOTHING
    },
    shell_tools: &["run_shell_command"],
    read_tools: &["read_file", "read_many_files"],
    search_tools: &["grep_search", "search_file_content", "glob"],
    fetch_tools: &["web_fetch"],
    edit_tools: &["write_file", "replace"],
    question_tools: &["ask_user"],
    in_process: false,
};

const QWEN: AgentProfile = AgentProfile {
    id: AgentId::Qwen,
    label: "Qwen Code",
    tool_prefix: "mcp__context-mode-rs__",
    capabilities: Capabilities { ask: true, ..NOTHING },
    shell_tools: &["run_shell_command"],
    read_tools: &["read_file"],
    search_tools: &["grep_search", "glob"],
    fetch_tools: &["web_fetch"],
    edit_tools: &["edit", "write_file", "notebook_edit"],
    question_tools: &["ask_user_question"],
    in_process: false,
};

const COPILOT_CLI: AgentProfile = AgentProfile {
    id: AgentId::CopilotCli,
    label: "Copilot CLI",
    tool_prefix: "context-mode-rs-",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        compaction: CompactionDelivery::NextPrompt,
        ..NOTHING
    },
    shell_tools: &["bash", "powershell"],
    read_tools: &["view"],
    search_tools: &["grep", "rg", "glob"],
    fetch_tools: &["web_fetch"],
    edit_tools: &["create", "edit", "str_replace_editor", "apply_patch"],
    question_tools: &["ask_user"],
    in_process: false,
};

const VS_CODE: AgentProfile = AgentProfile {
    id: AgentId::VsCode,
    label: "VS Code",
    tool_prefix: "mcp_context-mode-rs_",
    capabilities: Capabilities {
        ask: true,
        compaction: CompactionDelivery::NextPrompt,
        ..NOTHING
    },
    shell_tools: &["run_in_terminal"],
    read_tools: &["read_file"],
    search_tools: &["grep_search", "file_search"],
    fetch_tools: &["fetch_webpage"],
    edit_tools: &[
        "create_file",
        "replace_string_in_file",
        "multi_replace_string_in_file",
        "insert_edit_into_file",
        "edit_notebook_file",
        "apply_patch",
    ],
    question_tools: &["vscode_askQuestions"],
    in_process: false,
};

const KIRO: AgentProfile = AgentProfile {
    id: AgentId::Kiro,
    label: "Kiro",
    tool_prefix: "@context-mode-rs/",
    capabilities: Capabilities {
        compaction: CompactionDelivery::Unsupported,
        ..NOTHING
    },
    shell_tools: &["execute_bash", "execute_pwsh", "shell"],
    read_tools: &["read_file", "fs_read", "read"],
    search_tools: &["grep_search", "file_search", "grep", "glob"],
    fetch_tools: &["web_fetch"],
    edit_tools: &["fs_write", "fs_append", "str_replace", "delete_file", "write"],
    question_tools: &[],
    in_process: false,
};

const ZCODE: AgentProfile = AgentProfile {
    id: AgentId::ZCode,
    label: "ZCode",
    tool_prefix: "mcp__context-mode-rs__",
    capabilities: NOTHING,
    shell_tools: &["Bash"],
    read_tools: &["Read"],
    search_tools: &["Grep", "Glob"],
    fetch_tools: &["WebFetch"],
    edit_tools: &["Edit", "Write"],
    question_tools: &["AskUserQuestion"],
    in_process: false,
};

const PI: AgentProfile = AgentProfile {
    id: AgentId::Pi,
    label: "Pi",
    tool_prefix: "",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        compaction: CompactionDelivery::NextPrompt,
        ..NOTHING
    },
    shell_tools: &["bash"],
    read_tools: &["read"],
    search_tools: &["grep", "find"],
    fetch_tools: &[],
    edit_tools: &["edit", "write"],
    question_tools: &[],
    in_process: true,
};

const OMP: AgentProfile = AgentProfile {
    id: AgentId::Omp,
    label: "OMP",
    search_tools: &["grep", "glob"],
    question_tools: &["ask"],
    ..PI
};

/// The compaction event itself carries the state block, so it decodes to a session start with source `compact`.
const OPENCODE: AgentProfile = AgentProfile {
    id: AgentId::OpenCode,
    label: "OpenCode",
    tool_prefix: "",
    capabilities: Capabilities {
        replace: ReplaceScope::All,
        rewrite: true,
        ..NOTHING
    },
    shell_tools: &["bash", "shell"],
    read_tools: &["read"],
    search_tools: &["grep", "glob"],
    fetch_tools: &["webfetch"],
    edit_tools: &["edit", "write", "apply_patch", "patch"],
    question_tools: &["question"],
    in_process: true,
};

pub(crate) fn profile(agent: AgentId) -> &'static AgentProfile {
    match agent {
        AgentId::ClaudeCode => &CLAUDE_CODE,
        AgentId::Codex => &CODEX,
        AgentId::Gemini => &GEMINI,
        AgentId::Qwen => &QWEN,
        AgentId::CopilotCli => &COPILOT_CLI,
        AgentId::VsCode => &VS_CODE,
        AgentId::Kiro => &KIRO,
        AgentId::ZCode => &ZCODE,
        AgentId::Pi => &PI,
        AgentId::Omp => &OMP,
        AgentId::OpenCode => &OPENCODE,
    }
}
