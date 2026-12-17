//! Text for people.

use std::fmt::Write as _;

use cm_core::{AgentId, Result};

use crate::agents::Target;

/// Every file with the entries it needs, as if it were new (`setup --print`).
pub fn text(agent: AgentId, targets: &[Target]) -> Result<String> {
    let mut out = format!("Entries for {agent}. Merge each block into the file above it.\n");
    for target in targets {
        let body = crate::with_ours(target, None)?;
        let _ = write!(out, "\n{}\n\n{}\n", target.path.display(), body.trim_end());
    }
    let _ = write!(out, "\n{}\n", next_steps(agent));
    Ok(out)
}

pub fn next_steps(agent: AgentId) -> &'static str {
    match agent {
        AgentId::ClaudeCode => "Start a new Claude Code session.",
        AgentId::Codex => {
            "Start Codex, run /hooks and trust the context-mode-rs hooks. Codex skips new and changed hooks until you do."
        }
        AgentId::Gemini => "Restart Gemini CLI.",
        AgentId::Qwen => "Restart Qwen Code.",
        AgentId::CopilotCli => "Restart Copilot CLI.",
        AgentId::VsCode => "Reload the VS Code window and start the context-mode-rs server when it asks.",
        AgentId::Kiro => "Restart Kiro.",
        AgentId::ZCode => "Restart ZCode.",
        AgentId::Pi => "Restart Pi, or run /reload.",
        AgentId::Omp => "Restart OMP.",
        AgentId::OpenCode => "Restart OpenCode.",
    }
}
