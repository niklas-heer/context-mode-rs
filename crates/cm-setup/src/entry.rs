//! What we want in a configuration file, independent of its syntax.

use cm_core::consts::NAME;
use serde_json::{Map, Value};

/// One object of ours: an MCP server or a hook handler.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// Always written as given.
    pub fixed: Map<String, Value>,
    /// Written when missing. A value that the user changed stays (UP-1).
    pub defaults: Map<String, Value>,
}

impl Entry {
    pub fn new(fixed: Value, defaults: Value) -> Self {
        let map = |v| match v {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        Self {
            fixed: map(fixed),
            defaults: map(defaults),
        }
    }

    pub fn to_value(&self) -> Value {
        let all = self.fixed.iter().chain(&self.defaults);
        Value::Object(all.map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    /// The fields that an existing object lacks or has wrong.
    pub fn missing_from(&self, old: &Value) -> Vec<(&str, &Value)> {
        let fixed = self.fixed.iter().filter(|(k, want)| match old.get(k.as_str()) {
            // The user may add flags after ours.
            Some(Value::Array(have)) if *k == "args" => {
                !want.as_array().is_some_and(|want| have.starts_with(want))
            }
            have => have != Some(want),
        });
        let defaults = self
            .defaults
            .iter()
            .filter(|(k, _)| old.get(k.as_str()).is_none());
        fixed.chain(defaults).map(|(k, v)| (k.as_str(), v)).collect()
    }
}

/// A hook of ours for one event of the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct HookEntry {
    pub event: &'static str,
    /// `None` when the event has nothing to match.
    pub matcher: Option<String>,
    pub handler: Entry,
}

/// The command line of a hook handler in any of the known shapes.
pub fn command_line(handler: &Value) -> String {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let action = handler.get("action").unwrap_or(handler);
    let mut words: Vec<String> = text(action, "command")
        .or_else(|| text(action, "bash"))
        .into_iter()
        .collect();
    let args = action.get("args").and_then(Value::as_array).into_iter().flatten();
    words.extend(args.filter_map(Value::as_str).map(str::to_owned));
    words.join(" ")
}

pub fn is_our_hook(handler: &Value) -> bool {
    let line = command_line(handler);
    line.contains(NAME) && line.contains(" hook --agent ")
}

/// Whether a command line or plugin name belongs to the original context-mode.
pub fn names_the_original(text: &str) -> bool {
    text.replace(NAME, "").contains("context-mode")
}
