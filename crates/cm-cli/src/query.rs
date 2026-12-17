//! Commands for people, and for subagents that have a shell but not our tools (HK-8).

use clap::Args;
use cm_core::adapter::Env;
use cm_core::error::Code;
use cm_core::store::{Filter, Purge, Scope, Stores};
use cm_core::text::{group_digits, shell_quote};
use cm_core::{AgentId, Error, Result, SessionId};
use cm_mcp::{ToolReply, call_tool};
use serde_json::{Value, json};

use crate::app::App;
use crate::args::Caller;
use crate::out;

#[derive(Debug, Args)]
pub struct SearchArgs {
    #[command(flatten)]
    caller: Caller,
    #[arg(required = true)]
    queries: Vec<String>,
    /// Only this source: a handle such as `s12`, or a label
    #[arg(long)]
    source: Option<String>,
    #[arg(long, value_parser = ["session", "worktree", "project"])]
    scope: Option<String>,
    /// Skip this many hits
    #[arg(long)]
    offset: Option<u64>,
}

#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct PurgeArgs {
    /// Rows of one session
    #[arg(long, value_name = "ID")]
    session: Option<String>,
    /// One source: a handle such as `s12`, or a label
    #[arg(long)]
    source: Option<String>,
    /// Everything that is stored for this project
    #[arg(long)]
    project: bool,
}

/// Agents that set a variable for the commands they run.
const MARKS: [(&str, AgentId); 5] = [
    ("CLAUDECODE", AgentId::ClaudeCode),
    ("CODEX_THREAD_ID", AgentId::Codex),
    ("GEMINI_CLI", AgentId::Gemini),
    ("QWEN_CODE", AgentId::Qwen),
    ("OPENCODE", AgentId::OpenCode),
];

/// The agent that runs us. `None` when no agent or more than one left its mark.
fn detect(env: &Env) -> Option<AgentId> {
    let mut found = MARKS
        .iter()
        .filter(|(var, _)| env.var(var).is_some())
        .map(|(_, a)| *a);
    found.next().filter(|_| found.next().is_none())
}

/// For commands that only read our own store, where the agent makes no difference to what is allowed.
pub fn agent_or_default(caller: &Caller, env: &Env) -> AgentId {
    caller
        .agent
        .or_else(|| detect(env))
        .unwrap_or(AgentId::ClaudeCode)
}

pub fn run(caller: &Caller, command: &[String]) -> Result<u8> {
    let app = App::new()?;
    let known = caller.agent.or_else(|| detect(&app.env));
    let app = if known.is_some() {
        app
    } else {
        App::with_all_rules()?
    };
    let code = match command {
        [line] => line.clone(),
        words => words.iter().map(|w| shell_quote(w)).collect::<Vec<_>>().join(" "),
    };
    let args = json!({"language": "shell", "code": code});
    let reply = call(&app, known.unwrap_or(AgentId::ClaudeCode), "ctx_execute", &args)?;
    out::say(&with_newline(&reply.blocks.join("\n")))?;
    Ok(exit_code(&reply))
}

pub fn search(args: &SearchArgs) -> Result<u8> {
    let app = App::new()?;
    let mut request = json!({"queries": args.queries});
    let options = [
        ("source", args.source.as_ref().map(|s| json!(s))),
        ("scope", args.scope.as_ref().map(|s| json!(s))),
        ("offset", args.offset.map(|n| json!(n))),
    ];
    if let Value::Object(fields) = &mut request {
        for (name, value) in options {
            fields.extend(value.map(|v| (name.to_owned(), v)));
        }
    }
    let agent = agent_or_default(&args.caller, &app.env);
    let reply = call(&app, agent, "ctx_search", &request)?;
    out::say(&with_newline(&reply.blocks.join("\n")))?;
    Ok(u8::from(reply.is_error))
}

/// The page goes to stdout byte for byte, and what is about the page to stderr (SE-10).
pub fn read(caller: &Caller, source: &str, offset: u64) -> Result<u8> {
    let app = App::new()?;
    let args = json!({"queries": [""], "source": source, "offset": offset});
    let reply = call(&app, agent_or_default(caller, &app.env), "ctx_search", &args)?;
    match reply.blocks.split_first() {
        Some((header, pages)) if !reply.is_error && !pages.is_empty() => {
            out::warn(header);
            out::say(&pages.concat())?;
        }
        _ => out::say(&with_newline(&reply.blocks.join("\n")))?,
    }
    Ok(u8::from(reply.is_error))
}

pub fn purge(args: &PurgeArgs) -> Result<u8> {
    let app = App::new()?;
    let mut ctx = app.request(AgentId::ClaudeCode)?;
    let store = app.stores.open(&ctx.project)?;
    let what = match (&args.session, &args.source) {
        (Some(session), _) => {
            ctx.session = SessionId::new(session.as_str());
            Purge::Session
        }
        (None, Some(source)) => {
            let filter = Filter {
                scope: Scope::Project,
                source: Some(source.clone()),
                ..Filter::default()
            };
            let found = store.find_source(&ctx, &filter)?;
            Purge::Source(
                found.ok_or_else(|| Error::new(Code::NotFound, format!("no source is called {source}")))?,
            )
        }
        (None, None) => Purge::Project,
    };
    let gone = store.purge(&ctx, what)?;
    out::say(&format!(
        "Deleted {} sources, {} journal rows and {} recordings.\n",
        group_digits(gone.sources),
        group_digits(gone.events),
        group_digits(gone.recordings)
    ))?;
    Ok(0)
}

fn call(app: &App, agent: AgentId, tool: &str, args: &Value) -> Result<ToolReply> {
    let services = app.services(agent)?;
    Ok(call_tool(&services, &app.request(agent)?, tool, args))
}

/// The command's own exit code. The first line of the reply is `exit <code> · …` (EX-3).
fn exit_code(reply: &ToolReply) -> u8 {
    let first = reply.blocks.first().map_or("", String::as_str);
    let code = first
        .strip_prefix("exit ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|code| code.parse().ok());
    code.unwrap_or(u8::from(reply.is_error))
}

pub fn with_newline(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') {
        text.to_owned()
    } else {
        format!("{text}\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str, is_error: bool) -> ToolReply {
        ToolReply {
            blocks: vec![text.to_owned()],
            is_error,
            stop_server: false,
        }
    }

    #[test]
    fn run_ends_with_the_exit_code_of_the_command() {
        assert_eq!(exit_code(&reply("exit 7 · 12 B · sandbox bwrap\nx", true)), 7);
        assert_eq!(exit_code(&reply("exit 0 · 0 B · sandbox bwrap", false)), 0);
        assert_eq!(exit_code(&reply("TIMEOUT: stopped", true)), 1);
    }

    #[test]
    fn two_marks_mean_that_the_agent_is_not_known() {
        let env = |vars: &[&str]| Env {
            vars: vars.iter().map(|v| ((*v).to_owned(), "1".to_owned())).collect(),
            ..Env::default()
        };
        assert_eq!(detect(&env(&["GEMINI_CLI"])), Some(AgentId::Gemini));
        assert_eq!(detect(&env(&["GEMINI_CLI", "CLAUDECODE"])), None);
        assert_eq!(detect(&env(&[])), None);
    }
}
