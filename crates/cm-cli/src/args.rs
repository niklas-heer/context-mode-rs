//! The command line.

use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use cm_core::store::Stores;
use cm_core::{AgentId, Result};

use crate::app::App;
use crate::{out, policy, query, serve, setup};

/// Keeps long tool output out of a coding agent's context window.
#[derive(Debug, Parser)]
#[command(name = cm_core::consts::NAME, version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Add our entries to the configuration of the installed agents
    Setup(setup::SetupArgs),
    /// Check the installation
    Doctor(setup::DoctorArgs),
    /// Write our entries again after an update of this program
    Upgrade {
        /// Only these agents, separated by commas
        #[arg(long, value_delimiter = ',')]
        agents: Vec<AgentId>,
    },
    /// Remove our entries from every agent
    Uninstall {
        /// Also delete everything that is stored
        #[arg(long)]
        confirm_delete: bool,
    },
    /// Run a shell command in the sandbox, store its output and print an excerpt
    Run {
        #[command(flatten)]
        caller: Caller,
        /// One shell command line, or a program with its arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Search the stored output of this project
    Search(query::SearchArgs),
    /// Print stored output in order
    Read {
        #[command(flatten)]
        caller: Caller,
        /// Handle such as `s12`, or a label
        source: String,
        /// Byte to start at
        #[arg(long, default_value_t = 0)]
        offset: u64,
    },
    /// Show how many bytes stayed out of the context
    Stats {
        #[command(flatten)]
        caller: Caller,
    },
    /// Delete stored rows of this project
    Purge(query::PurgeArgs),
    /// Check, activate and compare policies
    Policy {
        #[command(subcommand)]
        command: policy::PolicyCommand,
    },
    /// Answer one hook event on stdin. Agents start this
    Hook {
        #[arg(long)]
        agent: AgentId,
        /// The data directory, instead of $CONTEXT_MODE_RS_HOME
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// Serve MCP on stdin and stdout. Agents start this
    Mcp {
        #[arg(long)]
        agent: AgentId,
        /// The project directory, for agents that do not tell
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// The data directory, instead of $CONTEXT_MODE_RS_HOME
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// Serve the JavaScript extension of an agent. Agents start this
    Bridge {
        #[arg(long)]
        agent: AgentId,
        /// The data directory, instead of $CONTEXT_MODE_RS_HOME
        #[arg(long)]
        home: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
pub struct Caller {
    /// The agent whose rules and session apply. Found by itself in most agents
    #[arg(long)]
    pub agent: Option<AgentId>,
}

/// Exit code of everything that fails and has no code of its own.
const FAILED: u8 = 1;

pub fn run() -> u8 {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // Help and version count as errors here. Printing can only fail when nobody reads it.
            let _ = e.print();
            return match e.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                // 2 means "some recordings cannot be compared" for a policy command (PO-6).
                _ if std::env::args().nth(1).as_deref() == Some("policy") => policy::FAILED,
                _ => 2,
            };
        }
    };
    let failed = if matches!(cli.command, Command::Policy { .. }) {
        policy::FAILED
    } else {
        FAILED
    };
    dispatch(cli.command).unwrap_or_else(|e| {
        out::fail(&e);
        failed
    })
}

fn dispatch(command: Command) -> Result<u8> {
    match command {
        Command::Setup(args) => setup::setup(&args),
        Command::Doctor(args) => setup::doctor(&args),
        Command::Upgrade { agents } => setup::upgrade(agents),
        Command::Uninstall { confirm_delete } => setup::uninstall(confirm_delete),
        Command::Run { caller, command } => query::run(&caller, &command),
        Command::Search(args) => query::search(&args),
        Command::Read {
            caller,
            source,
            offset,
        } => query::read(&caller, &source, offset),
        Command::Stats { caller } => {
            let app = App::new()?;
            let ctx = app.request(query::agent_or_default(&caller, &app.env))?;
            let usage = app.stores.open(&ctx.project)?.usage(&ctx)?;
            out::say(&query::with_newline(&cm_session::stats_report(&usage)))?;
            Ok(0)
        }
        Command::Purge(args) => query::purge(&args),
        Command::Policy { command } => policy::run(command),
        Command::Hook { agent, home } => Ok(crate::hook::reply(agent, home)),
        Command::Mcp {
            agent,
            workspace,
            home,
        } => serve::mcp(agent, workspace.as_deref(), home).map(|()| 0),
        Command::Bridge { agent, home } => serve::bridge(agent, home).map(|()| 0),
    }
}
