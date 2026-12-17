//! Codex `.rules` files: calls such as `prefix_rule(pattern = ["git", ["push", "fetch"]], decision = "prompt")`.
//!
//! The files are Starlark. Only plain calls with literal arguments are read. Anything else is an error, so that our
//! tools refuse instead of missing a rule.

use std::iter::Peekable;
use std::path::Path;
use std::str::Chars;

use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, RuleTool, UserRule};
use cm_core::text::shell_quote;
use cm_core::{AgentId, Result};

use super::Origin;
use crate::files::{broken, list, read};
use crate::paths::config_dir;

pub(super) fn rules(env: &Env, worktree: &Path) -> Result<Vec<UserRule>> {
    let mut rules = Vec::new();
    for dir in [config_dir(AgentId::Codex, env), worktree.join(".codex")] {
        for file in list(&dir.join("rules"), "rules")? {
            let text = read(&file)?.unwrap_or_default();
            let calls = parse(&text).map_err(|problem| broken(&file, problem))?;
            let origin = Origin {
                file: &file,
                base: worktree,
            };
            for call in calls {
                add(&origin, &call, &mut rules).map_err(|problem| broken(&file, problem))?;
            }
        }
    }
    Ok(rules)
}

#[derive(Debug, PartialEq)]
enum Value {
    Text(String),
    List(Vec<Value>),
    /// A number, `True`, `False` or `None`. No field that matters here has one.
    Other,
}

struct Call {
    name: String,
    arguments: Vec<(String, Value)>,
}

fn add(origin: &Origin<'_>, call: &Call, rules: &mut Vec<UserRule>) -> Result<(), String> {
    let argument = |name: &str| call.arguments.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let text = |name: &str| match argument(name) {
        Some(Value::Text(s)) => Some(s.as_str()),
        _ => None,
    };
    let effect = match text("decision") {
        Some("forbidden" | "deny") => RuleEffect::Deny,
        Some("prompt") => RuleEffect::Ask,
        // `allow` is the default.
        Some("allow") | None => return Ok(()),
        Some(other) => return Err(format!("unknown decision `{other}`")),
    };
    match call.name.as_str() {
        "prefix_rule" => {
            let Some(Value::List(pattern)) = argument("pattern") else {
                return Err("prefix_rule needs a pattern list".to_owned());
            };
            for prefix in prefixes(pattern)? {
                rules.push(origin.rule(effect, RuleTool::Shell, Some(format!("{prefix} *"))));
            }
        }
        "network_rule" => {
            let host = text("host").ok_or("network_rule needs a host")?;
            rules.push(origin.rule(effect, RuleTool::Fetch, Some(format!("domain:{host}"))));
        }
        _ => {}
    }
    Ok(())
}

/// Every command prefix that the pattern stands for. An inner list is a choice.
fn prefixes(pattern: &[Value]) -> Result<Vec<String>, String> {
    let mut out = vec![String::new()];
    for element in pattern {
        let choices = match element {
            Value::Text(word) => vec![word],
            Value::List(words) => words
                .iter()
                .map(|w| match w {
                    Value::Text(word) => Ok(word),
                    _ => Err("a pattern choice must be a string"),
                })
                .collect::<Result<_, _>>()?,
            Value::Other => return Err("a pattern element must be a string or a list".to_owned()),
        };
        out = out
            .iter()
            .flat_map(|prefix| {
                choices
                    .iter()
                    .map(move |word| format!("{prefix} {}", shell_quote(word)).trim_start().to_owned())
            })
            .collect();
    }
    Ok(out)
}

fn parse(text: &str) -> Result<Vec<Call>, String> {
    let mut reader = Reader {
        chars: text.chars().peekable(),
    };
    let mut calls = Vec::new();
    while reader.peek().is_some() {
        let name = reader.name()?;
        if !matches!(name.as_str(), "prefix_rule" | "network_rule" | "host_executable") {
            return Err(format!("`{name}` is not a rule that context-mode-rs knows"));
        }
        reader.expect('(')?;
        let mut arguments = Vec::new();
        while !reader.take(')') {
            let name = reader.name()?;
            reader.expect('=')?;
            arguments.push((name, reader.value()?));
            if !reader.take(',') && reader.peek() != Some(')') {
                return Err("expected `,` or `)`".to_owned());
            }
        }
        calls.push(Call { name, arguments });
    }
    Ok(calls)
}

struct Reader<'a> {
    chars: Peekable<Chars<'a>>,
}

impl Reader<'_> {
    /// The next character that is not white space or part of a comment.
    fn peek(&mut self) -> Option<char> {
        loop {
            match self.chars.peek()? {
                '#' => while self.chars.next_if(|c| *c != '\n').is_some() {},
                c if c.is_whitespace() || *c == ';' => {
                    self.chars.next();
                }
                c => return Some(*c),
            }
        }
    }

    fn take(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        if found {
            self.chars.next();
        }
        found
    }

    fn expect(&mut self, wanted: char) -> Result<(), String> {
        self.take(wanted)
            .then_some(())
            .ok_or_else(|| format!("expected `{wanted}`"))
    }

    fn name(&mut self) -> Result<String, String> {
        let first = self.peek();
        let mut name = String::new();
        while let Some(c) = self.chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
            name.push(c);
        }
        if name.is_empty() {
            return Err(format!("expected a name before `{}`", first.unwrap_or(' ')));
        }
        Ok(name)
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.peek() {
            Some(quote @ ('"' | '\'')) => self.string(quote, false).map(Value::Text),
            Some('[') => {
                self.chars.next();
                let mut items = Vec::new();
                while !self.take(']') {
                    items.push(self.value()?);
                    if !self.take(',') && self.peek() != Some(']') {
                        return Err("expected `,` or `]`".to_owned());
                    }
                }
                Ok(Value::List(items))
            }
            _ => {
                let word = self.name()?;
                match (word.as_str(), self.chars.peek().copied()) {
                    ("r", Some(quote @ ('"' | '\''))) => self.string(quote, true).map(Value::Text),
                    ("True" | "False" | "None", _) => Ok(Value::Other),
                    _ if word.chars().all(|c| c.is_ascii_digit()) => Ok(Value::Other),
                    _ => Err(format!("`{word}` is not a literal value")),
                }
            }
        }
    }

    fn string(&mut self, quote: char, raw: bool) -> Result<String, String> {
        self.chars.next();
        let mut long = false;
        if self.chars.next_if_eq(&quote).is_some() {
            if self.chars.next_if_eq(&quote).is_none() {
                return Ok(String::new());
            }
            long = true;
        }
        let mut out = String::new();
        while let Some(c) = self.chars.next() {
            if c == '\\' {
                let next = self.chars.next().ok_or("a string is not closed")?;
                match next {
                    _ if raw => out.extend(['\\', next]),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    '\n' => {}
                    other => out.push(other),
                }
            } else if c != quote {
                out.push(c);
            } else if !long {
                return Ok(out);
            } else if self.chars.next_if_eq(&quote).is_some() {
                if self.chars.next_if_eq(&quote).is_some() {
                    return Ok(out);
                }
                out.extend([quote, quote]);
            } else {
                out.push(quote);
            }
        }
        Err("a string is not closed".to_owned())
    }
}
