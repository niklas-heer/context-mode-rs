//! The user's own deny and ask rules, in the syntax of agent settings files.
//!
//! Shell patterns are a command prefix (`npm run:*`), a wildcard (`git push *`) or an exact command. Path patterns
//! work like `.gitignore`, with `//` for an absolute path and `~/` for the home directory.

use std::path::{Component, Path, PathBuf};

use cm_core::event::{ToolCall, ToolKind};
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use cm_core::text;

use crate::glob::{self, Syntax};
use crate::shell::{Analysis, Call};

/// Commands whose arguments name files that they print or copy.
const READERS: [&str; 36] = [
    "cat", "bat", "batcat", "head", "tail", "less", "more", "nl", "tac", "sed", "awk", "gawk", "grep",
    "egrep", "fgrep", "rg", "jq", "yq", "cut", "sort", "uniq", "diff", "comm", "wc", "xxd", "od", "hexdump",
    "strings", "base64", "cp", "mv", "source", ".", "tar", "zip", "curl",
];

/// Commands whose arguments name files that they change.
const WRITERS: [&str; 9] = [
    "tee", "cp", "mv", "rm", "touch", "truncate", "ln", "chmod", "install",
];

/// A rule that applies, and what it applies to.
pub struct Found<'a> {
    pub rule: &'a UserRule,
    pub subject: String,
}

impl Found<'_> {
    /// One line that names the rule and the file it comes from.
    pub fn reason(&self, redact: impl Fn(&str) -> String) -> String {
        let effect = match self.rule.effect {
            RuleEffect::Deny => "denied",
            RuleEffect::Ask => "held for confirmation",
        };
        let pattern = self.rule.pattern.as_deref().unwrap_or("*");
        let subject = redact(&self.subject);
        let subject = text::prefix(text::first_line(&subject), 120);
        redact(&format!(
            "`{subject}` is {effect} by the rule `{pattern}` in {}",
            self.rule.origin.display()
        ))
    }
}

/// What to do when the text cannot be parsed and a rule might apply.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    /// Only a deny rule wins.
    DenyOnly,
    /// Every rule wins.
    Strict,
}

pub struct Rules<'a> {
    all: &'a [UserRule],
    cwd: &'a Path,
    home: Option<PathBuf>,
}

impl<'a> Rules<'a> {
    pub fn new(rules: &'a [UserRule], cwd: &'a Path) -> Self {
        let home = cm_core::project::user_home().ok();
        Self {
            all: rules,
            cwd,
            home,
        }
    }

    /// The first deny rule that applies, else the first ask rule.
    fn first(&self, applies: impl Fn(&UserRule) -> Option<String>) -> Option<Found<'a>> {
        [RuleEffect::Deny, RuleEffect::Ask]
            .into_iter()
            .find_map(|effect| {
                self.all.iter().filter(|r| r.effect == effect).find_map(|rule| {
                    let subject = applies(rule)?;
                    Some(Found { rule, subject })
                })
            })
    }

    pub fn check_call(&self, call: &ToolCall, shell: Option<&Analysis>) -> Option<Found<'a>> {
        self.first(|rule| {
            if let RuleTool::Named(name) = &rule.tool {
                return named(name, rule.pattern.as_deref(), call).then(|| call.host_name.clone());
            }
            match &call.kind {
                ToolKind::Shell { command, .. } => {
                    shell.and_then(|s| self.shell(rule, command, s, Doubt::DenyOnly))
                }
                ToolKind::Read { path, .. } => self.path(rule, &RuleTool::Read, path, None),
                ToolKind::Search { path, pattern } => {
                    let place = path.as_deref().unwrap_or(".");
                    if rule.tool == RuleTool::Search && rule.pattern.is_none() {
                        return Some(pattern.clone());
                    }
                    self.path(rule, &RuleTool::Search, place, None).or_else(|| {
                        let covers_some = rule.pattern.is_some();
                        covers_some
                            .then(|| self.path(rule, &RuleTool::Read, place, None))
                            .flatten()
                    })
                }
                ToolKind::Edit { paths } => paths
                    .iter()
                    .find_map(|p| self.path(rule, &RuleTool::Edit, p, None)),
                ToolKind::Fetch { url } => {
                    let applies = rule.tool == RuleTool::Fetch && covers_url(rule.pattern.as_deref(), url);
                    applies.then(|| url.clone())
                }
                ToolKind::Own { .. } | ToolKind::ForeignMcp { .. } | ToolKind::Question | ToolKind::Other => {
                    None
                }
            }
        })
    }

    pub fn check_shell(&self, code: &str, shell: &Analysis) -> Option<Found<'a>> {
        self.first(|rule| self.shell(rule, code, shell, Doubt::Strict))
    }

    pub fn check_read(&self, path: &str) -> Option<Found<'a>> {
        self.first(|rule| self.path(rule, &RuleTool::Read, path, None))
    }

    /// A path that occurs in code. A rule without a pattern does not count, because the code may not read it.
    pub fn check_mentioned(&self, path: &str) -> Option<Found<'a>> {
        self.first(|rule| {
            let specific = rule.pattern.is_some();
            specific
                .then(|| self.path(rule, &RuleTool::Read, path, None))
                .flatten()
        })
    }

    fn shell(&self, rule: &UserRule, code: &str, shell: &Analysis, doubt: Doubt) -> Option<String> {
        match rule.tool {
            RuleTool::Shell => {
                let Some(pattern) = rule.pattern.as_deref() else {
                    return Some(code.trim().to_owned());
                };
                let found = shell
                    .calls
                    .iter()
                    .flat_map(spellings)
                    .chain([code.trim().to_owned()])
                    .find(|text| covers_command(pattern, text));
                let unsure = !shell.parsed || shell.calls.iter().any(|c| c.opaque);
                let wins = rule.effect == RuleEffect::Deny || doubt == Doubt::Strict;
                found.or_else(|| (unsure && wins && may_cover(pattern, code)).then(|| code.trim().to_owned()))
            }
            // A rule without a pattern is about the agent's own file tools.
            RuleTool::Read | RuleTool::Edit if rule.pattern.is_some() => {
                shell.calls.iter().find_map(|call| {
                    let (redirected, commands) = if rule.tool == RuleTool::Read {
                        (&call.reads, READERS.as_slice())
                    } else {
                        (&call.writes, WRITERS.as_slice())
                    };
                    let name = call.name();
                    let edits_in_place = name == "sed" && call.argv.iter().any(|a| a.starts_with("-i"));
                    let named = commands.contains(&name) || (rule.tool == RuleTool::Edit && edits_in_place);
                    let arguments = call.argv.iter().skip(1).filter(|_| named).map(|a| {
                        let value = a.split_once('=').map(|(_, v)| v);
                        value.filter(|_| a.starts_with('-')).unwrap_or(a.as_str())
                    });
                    redirected
                        .iter()
                        .map(String::as_str)
                        .chain(arguments)
                        .find_map(|p| self.path(rule, &rule.tool, p, call.dir.as_deref()))
                })
            }
            _ => None,
        }
    }

    /// `path` when `rule` is about `tool` and covers it.
    fn path(&self, rule: &UserRule, tool: &RuleTool, path: &str, dir: Option<&str>) -> Option<String> {
        if rule.tool != *tool {
            return None;
        }
        let Some(pattern) = rule.pattern.as_deref() else {
            return Some(path.to_owned());
        };
        let start = dir.map_or_else(|| self.cwd.to_path_buf(), |d| self.cwd.join(self.expand(d)));
        let written = start.join(self.expand(path));
        let plain = normalize(&written);
        // The real path too, so that a link does not lead around a rule. The kernel follows a link before it goes up with
        // `..`, and a shell's `cd` does it the other way round.
        let real = [real_path(&written), real_path(&plain)];
        let covered = real
            .into_iter()
            .flatten()
            .chain([plain])
            .any(|path| self.covers_path(pattern, &rule.base, &path));
        covered.then(|| path.to_owned())
    }

    fn expand(&self, path: &str) -> PathBuf {
        match (path.strip_prefix('~'), &self.home) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                home.join(rest.trim_start_matches('/'))
            }
            _ => PathBuf::from(path),
        }
    }

    fn covers_path(&self, pattern: &str, base: &Path, path: &Path) -> bool {
        let under = |root: &Path, pattern: &str| {
            let root = normalize(root);
            [Some(root.clone()), real_path(&root)]
                .into_iter()
                .flatten()
                .any(|root| {
                    path.strip_prefix(&root)
                        .is_ok_and(|rest| glob::matches_components(&segments(pattern), &names(rest)))
                })
        };
        if let Some(absolute) = pattern.strip_prefix("//") {
            return under(Path::new("/"), absolute);
        }
        if let Some(rest) = pattern.strip_prefix("~/") {
            return self.home.as_deref().is_some_and(|home| under(home, rest));
        }
        if let Some(rest) = pattern.strip_prefix('/') {
            // Agents disagree on whether this is absolute, so both readings count.
            return under(base, rest) || under(Path::new("/"), rest);
        }
        let pattern = pattern
            .strip_prefix("./")
            .map_or((pattern, false), |rest| (rest, true));
        match pattern {
            (name, false) if !name.trim_end_matches('/').contains('/') => {
                let name = name.trim_end_matches('/');
                names(path)
                    .iter()
                    .any(|part| glob::matches(name, part, Syntax::Full))
            }
            (rest, _) => under(base, rest),
        }
    }
}

impl Call {
    /// The command without its directory.
    pub fn name(&self) -> &str {
        let first = self.argv.first().map_or("", String::as_str);
        first.rsplit('/').next().unwrap_or_default()
    }
}

/// The ways to write one command that a rule may be about.
fn spellings(call: &Call) -> Vec<String> {
    let full = call.argv.join(" ");
    let mut out = Vec::new();
    if !call.assigns.is_empty() {
        out.push(format!("{} {full}", call.assigns.join(" ")));
    }
    let name = call.name();
    let rest = call.argv.get(1..).unwrap_or_default();
    if name != call.argv.first().map_or("", String::as_str) {
        out.push([&[name.to_owned()], rest].concat().join(" "));
    }
    if name == "git" {
        // `git -C dir push` is `git push`.
        let mut words = rest.iter().peekable();
        while let Some(option) = words.next_if(|w| w.starts_with('-')) {
            if matches!(
                option.as_str(),
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
            ) {
                words.next();
            }
        }
        let subcommand: Vec<&str> = words.map(String::as_str).collect();
        if subcommand.len() < rest.len() {
            out.push(format!("git {}", subcommand.join(" ")));
        }
    }
    out.push(full);
    out
}

fn covers_command(pattern: &str, command: &str) -> bool {
    let pattern = pattern.trim();
    // Both forms ask for a word border, so `ls *` covers `ls` and `ls -l` but not `lsof`.
    let prefix = pattern.strip_suffix(":*").or_else(|| pattern.strip_suffix(" *"));
    if let Some(prefix) = prefix {
        return glob::matches(prefix, command, Syntax::StarOnly)
            || glob::matches(&format!("{prefix} *"), command, Syntax::StarOnly);
    }
    glob::matches(pattern, command, Syntax::StarOnly)
}

/// Whether `pattern` could be about `code`, which was not understood (HK-5): all of its fixed words occur in it.
fn may_cover(pattern: &str, code: &str) -> bool {
    let bare: String = code.chars().filter(|c| !matches!(c, '\'' | '"' | '\\')).collect();
    let is_part = |c: char| c.is_ascii_alphanumeric() || "_-./@+=".contains(c);
    let words: Vec<&str> = [code, bare.as_str()]
        .into_iter()
        .flat_map(|t| t.split(|c| !is_part(c)))
        .collect();
    let pattern = pattern.strip_suffix(":*").unwrap_or(pattern);
    pattern
        .split([' ', '*', '\t'])
        .filter(|w| !w.is_empty())
        .all(|wanted| {
            if wanted.chars().all(is_part) {
                words
                    .iter()
                    .any(|w| *w == wanted || w.rsplit('/').next() == Some(wanted))
            } else {
                code.contains(wanted)
            }
        })
}

fn covers_url(pattern: Option<&str>, url: &str) -> bool {
    let Some(pattern) = pattern else {
        return true;
    };
    match pattern.strip_prefix("domain:") {
        Some(domain) => host_matches(domain, crate::shell::host_of(url)),
        None => glob::matches(pattern, url, Syntax::StarOnly),
    }
}

/// `example.com`, or `*.example.com` for every host below it.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    glob::matches(&pattern, &host, Syntax::StarOnly)
}

fn named(name: &str, pattern: Option<&str>, call: &ToolCall) -> bool {
    let canonical = match &call.kind {
        ToolKind::ForeignMcp { server, tool } => format!("mcp__{server}__{tool}"),
        _ => call.host_name.clone(),
    };
    let is_tool = [call.host_name.as_str(), canonical.as_str()].iter().any(|own| {
        // `mcp__server` covers every tool of the server.
        glob::matches(name, own, Syntax::StarOnly)
            || (name.starts_with("mcp__")
                && own.strip_prefix(name).is_some_and(|rest| rest.starts_with("__")))
    });
    let covers_input = pattern.is_none_or(|pattern| {
        call.input.as_object().is_some_and(|fields| {
            fields
                .values()
                .filter_map(serde_json::Value::as_str)
                .any(|value| glob::matches(pattern, value, Syntax::StarOnly))
        })
    });
    is_tool && covers_input
}

fn segments(pattern: &str) -> Vec<&str> {
    pattern
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect()
}

fn names(path: &Path) -> Vec<&str> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect()
}

/// Resolve `.` and `..` by text.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The path after links, also when its last parts do not exist yet.
fn real_path(path: &Path) -> Option<PathBuf> {
    path.ancestors().find_map(|known| {
        let real = known.canonicalize().ok()?;
        Some(normalize(&real.join(path.strip_prefix(known).ok()?)))
    })
}
