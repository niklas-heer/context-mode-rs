//! Which tool calls each agent's hooks listen to (AG-2).

use cm_core::AgentId;
use cm_core::agent::{AgentProfile, ReplaceScope};

struct Tools {
    /// Shell, read, search, fetch and edit tools.
    own: Vec<&'static str>,
    question: Vec<&'static str>,
    /// Names of the tools that a hook answers with `ask` (MC-5b). Empty when the agent cannot ask.
    confirm: Vec<String>,
    /// Pattern for tools of other MCP servers. `None` when their results cannot be replaced.
    foreign: Option<&'static str>,
}

/// Matcher for events before a tool runs. Question tools are here because the next prompt can be the answer (HK-10).
///
/// Two agents can share a file, so this takes a list.
pub fn before(agents: &[&AgentProfile]) -> String {
    any_of(agents.iter().flat_map(|agent| {
        let t = tools(agent);
        let own = t.own.into_iter().chain(t.question).map(str::to_owned);
        own.chain(t.confirm).collect::<Vec<_>>()
    }))
}

/// Matcher for events after a tool ran. Question tools are here because an answer is a decision (HK-10).
pub fn after(agents: &[&AgentProfile]) -> String {
    any_of(agents.iter().flat_map(|agent| {
        let t = tools(agent);
        let own = t.own.into_iter().chain(t.question).chain(t.foreign);
        own.map(str::to_owned).collect::<Vec<_>>()
    }))
}

/// Anchored, because an unanchored `Read` also matches `ReadMcpResource`.
fn any_of(names: impl Iterator<Item = String>) -> String {
    let mut all: Vec<String> = Vec::new();
    for name in names {
        if !all.contains(&name) {
            all.push(name);
        }
    }
    format!("^({})$", all.join("|"))
}

fn tools(p: &AgentProfile) -> Tools {
    let foreign = match p.id {
        AgentId::Gemini => "mcp_.+",
        // Copilot names MCP tools `<server>-<tool>`. Its own tools have no hyphen.
        AgentId::CopilotCli | AgentId::VsCode => ".+-.+",
        _ => "mcp__.+",
    };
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
