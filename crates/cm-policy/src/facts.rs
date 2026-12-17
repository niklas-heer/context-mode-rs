//! Facts for the policy. They follow `policy/host.mr` field by field, and all text in them is redacted.

use cm_core::agent::{AgentProfile, ReplaceScope};
use cm_core::consts::REPLACE_TRIGGER;
use cm_core::event::{Route, ToolCall, ToolKind, ToolOutcome};
use cm_core::policy::PostContext;
use cm_core::text;
use morrow::HostValue;

use crate::rules::host_matches;
use crate::shell::{self, Analysis};

/// Version of the code in this module and in [`crate::shell`]. Raise it when the same call gives other facts.
pub const EXTRACTOR: u32 = 2;

const MAX_COMMAND: usize = 4_096;
const MAX_COMMANDS: usize = 64;
const MAX_WORDS: usize = 512;

/// Hosts that the agent's own fetch tool may always open.
const ALWAYS_ALLOWED: &str = "claude.ai";

/// Builds fact records. Holds what every record needs.
pub struct Facts<'a> {
    pub redact: &'a dyn Fn(&str) -> String,
    pub allow_hosts: &'a [String],
}

fn record(name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Record {
        type_name: format!("host.{name}"),
        fields,
    }
}

fn variant(type_name: &str, name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: type_name.to_owned(),
        variant_name: name.to_owned(),
        fields,
    }
}

fn option(value: Option<HostValue>) -> HostValue {
    match value {
        Some(value) => variant("Option", "Some", vec![value]),
        None => variant("Option", "None", Vec::new()),
    }
}

fn int(n: usize) -> HostValue {
    HostValue::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

const fn route_name(route: Route) -> &'static str {
    match route {
        Route::Tools => "Tools",
        Route::Shell => "Shell",
        Route::Read => "Read",
        Route::None => "Unreachable",
    }
}

const fn can_replace(agent: &AgentProfile, kind: &ToolKind) -> bool {
    match agent.capabilities.replace {
        ReplaceScope::All => true,
        ReplaceScope::McpOnly => matches!(kind, ToolKind::ForeignMcp { .. }),
        ReplaceScope::None => false,
    }
}

impl Facts<'_> {
    fn text(&self, text: &str) -> HostValue {
        HostValue::String((self.redact)(text))
    }

    /// The order matters: half a secret is no longer found.
    fn cut(&self, text: &str, most: usize) -> HostValue {
        HostValue::String(text::prefix(&(self.redact)(text), most).to_owned())
    }

    pub fn commands(&self, shell: &Analysis) -> HostValue {
        let commands = shell.calls.iter().take(MAX_COMMANDS);
        HostValue::List(commands.map(|c| self.cut(&c.argv.join(" "), MAX_WORDS)).collect())
    }

    fn shell(&self, command: &str, shell: &Analysis) -> HostValue {
        let command = text::prefix(&(self.redact)(command.trim()), MAX_COMMAND).to_owned();
        let simple = shell.parsed
            && shell.calls.len() == 1
            && !command.contains(['\n', '|', '>', '<', '&', ';', '$', '`']);
        let quoted = if simple {
            command.clone()
        } else {
            text::shell_quote(&command)
        };
        let http = shell.http.as_ref().map(|http| {
            let url = http.url.as_deref().map(|u| self.text(u));
            record("Http", vec![option(url), HostValue::Bool(http.plain_get)])
        });
        record(
            "ShellCall",
            vec![
                HostValue::String(command),
                HostValue::String(quoted),
                HostValue::Bool(shell.parsed),
                self.commands(shell),
                option(http),
                option(shell.build.as_deref().map(|b| self.text(b))),
                HostValue::List(
                    shell
                        .dumps
                        .iter()
                        .take(MAX_COMMANDS)
                        .map(|p| self.text(p))
                        .collect(),
                ),
                HostValue::Bool(shell.bounded_read),
            ],
        )
    }

    fn call(&self, call: &ToolCall, shell: Option<&Analysis>) -> HostValue {
        let of = |name: &str, fields| variant("host.Call", name, fields);
        match &call.kind {
            ToolKind::Shell { command, .. } => {
                let nothing = Analysis::default();
                of("Shell", vec![self.shell(command, shell.unwrap_or(&nothing))])
            }
            ToolKind::Read { path, bounded } => {
                let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
                let extension = name.rsplit_once('.').map_or("", |(_, e)| e).to_ascii_lowercase();
                let fields = vec![
                    self.text(path),
                    self.text(name),
                    self.text(&extension),
                    HostValue::Bool(*bounded),
                ];
                of("Read", vec![record("ReadCall", fields)])
            }
            ToolKind::Fetch { url } => {
                let host = shell::host_of(url).to_ascii_lowercase();
                let allowed = host == ALWAYS_ALLOWED
                    || self
                        .allow_hosts
                        .iter()
                        .any(|pattern| host_matches(pattern, &host));
                let fields = vec![self.text(url), self.text(&host), HostValue::Bool(allowed)];
                of("Fetch", vec![record("FetchCall", fields)])
            }
            ToolKind::Search { pattern, path } => of(
                "Search",
                vec![self.text(pattern), self.text(path.as_deref().unwrap_or(""))],
            ),
            ToolKind::Edit { paths } => {
                let paths = paths.iter().take(MAX_COMMANDS).map(|p| self.text(p)).collect();
                of("Edit", vec![HostValue::List(paths)])
            }
            ToolKind::Own { tool } => of("Own", vec![self.text(tool)]),
            ToolKind::ForeignMcp { server, tool } => of("Mcp", vec![self.text(server), self.text(tool)]),
            ToolKind::Question | ToolKind::Other => of("Other", Vec::new()),
        }
    }

    pub fn pre(
        &self,
        agent: &AgentProfile,
        route: Route,
        call: &ToolCall,
        shell: Option<&Analysis>,
    ) -> HostValue {
        let tool = |name: &str| HostValue::String(agent.tool_name(name));
        record(
            "PreFacts",
            vec![
                HostValue::String(agent.id.as_str().to_owned()),
                self.text(&call.host_name),
                self.call(call, shell),
                variant("host.Route", route_name(route), Vec::new()),
                record(
                    "ToolNames",
                    vec![tool("ctx_execute"), tool("ctx_index"), tool("ctx_search")],
                ),
                HostValue::Bool(can_replace(agent, &call.kind)),
                HostValue::Bool(agent.capabilities.ask),
            ],
        )
    }

    pub fn post(
        &self,
        agent: &AgentProfile,
        call: &ToolCall,
        shell: Option<&Analysis>,
        result: &ToolOutcome,
        post: PostContext,
    ) -> HostValue {
        let exit_code = result.exit_code.map(|c| HostValue::Int(i64::from(c)));
        record(
            "PostFacts",
            vec![
                HostValue::String(agent.id.as_str().to_owned()),
                self.text(&call.host_name),
                self.call(call, shell),
                variant("host.Route", route_name(post.route), Vec::new()),
                int(result.text.len()),
                int(result.text.lines().count()),
                option(exit_code),
                HostValue::Bool(result.is_error),
                HostValue::Bool(result.text_only),
                HostValue::Bool(post.can_replace),
                HostValue::Bool(post.instruction_file),
                HostValue::Bool(post.lost_bet),
                HostValue::Bool(may_replace(call, result, post)),
            ],
        )
    }
}

/// The results that no policy may replace (HK-6, HK-7).
fn may_replace(call: &ToolCall, result: &ToolOutcome, post: PostContext) -> bool {
    let bounded = matches!(call.kind, ToolKind::Read { bounded: true, .. });
    let own = matches!(call.kind, ToolKind::Own { .. });
    let reachable = post.can_replace && post.route != Route::None;
    let plain = result.text_only && !result.is_error;
    let wanted = post.instruction_file || post.lost_bet || bounded || own;
    reachable && plain && !wanted && result.text.len() > REPLACE_TRIGGER
}

/// Size of the result and [`may_replace`] from the arguments of `post_tool`.
pub fn post_guard(args: &[HostValue]) -> Option<(usize, bool)> {
    let [HostValue::Record { fields, .. }] = args else {
        return None;
    };
    match fields.as_slice() {
        [
            _,
            _,
            _,
            _,
            HostValue::Int(bytes),
            ..,
            HostValue::Bool(may_replace),
        ] => Some((usize::try_from(*bytes).ok()?, *may_replace)),
        _ => None,
    }
}

/// Whether a recorded or new `SandboxRequest` asks for network and write access.
pub fn wanted_access(args: &[HostValue]) -> Option<(bool, bool)> {
    let [HostValue::Record { fields, .. }] = args else {
        return None;
    };
    match fields.as_slice() {
        [.., HostValue::Bool(network), HostValue::Bool(write)] => Some((*network, *write)),
        _ => None,
    }
}

pub fn sandbox(language: &str, commands: HostValue, network: bool, write: bool) -> HostValue {
    record(
        "SandboxRequest",
        vec![
            HostValue::String(language.to_owned()),
            commands,
            HostValue::Bool(network),
            HostValue::Bool(write),
        ],
    )
}
