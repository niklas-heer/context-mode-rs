//! Edits of JSON files that keep comments, key order and formatting (SU-3).

use cm_core::{Error, Result};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstArray, CstInputValue, CstNode, CstObject, CstObjectProp, CstRootNode};
use serde_json::{Map, Value};

use crate::entry::{Entry, HookEntry, is_our_hook};

/// Keys from the root to a value.
pub type Keys = &'static [&'static str];

/// How an agent arranges its hook handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `{"<event>": [{"matcher": …, "hooks": [handler]}]}`
    Grouped,
    /// `{"<event>": [{"matcher": …, …handler}]}`
    Flat,
    /// `[{"trigger": "<event>", "matcher": …, …handler}]`
    List,
}

/// One thing of ours in a JSON file.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// The object at a key, such as an MCP server.
    Object { at: Keys, entry: Entry },
    /// Our handlers below `at`.
    Hooks {
        at: Keys,
        shape: Shape,
        wanted: Vec<HookEntry>,
    },
    /// Fields that the file needs around our entries. Removed only when nothing else is left beside them.
    Frame { at: Keys, entry: Entry },
    /// A string in a list.
    Item { at: Keys, value: &'static str },
}

/// Write `parts` into `text`. The same text comes back when everything is in place.
pub fn add(text: &str, parts: &[Part]) -> Result<String> {
    let doc = Doc::parse(text)?;
    for part in parts {
        match part {
            Part::Object { at, entry } | Part::Frame { at, entry } => merge(&doc.create(at)?, entry)?,
            Part::Hooks { at, shape, wanted } => doc.sync_hooks(at, *shape, wanted).map(|_| ())?,
            Part::Item { at, value } => doc.add_item(at, value)?,
        }
    }
    Ok(doc.finish(text))
}

/// Take `parts` out of `text`. `None` when nothing of ours was in it.
pub fn remove(text: &str, parts: &[Part]) -> Result<Option<String>> {
    let doc = Doc::parse(text)?;
    let mut removed = false;
    for part in parts {
        removed |= match part {
            Part::Object { at, .. } => doc.remove_at(at)?,
            Part::Hooks { at, shape, .. } => doc.sync_hooks(at, *shape, &[])?,
            Part::Item { at, value } => doc.remove_item(at, value)?,
            Part::Frame { .. } => false,
        };
    }
    if !removed {
        return Ok(None);
    }
    for part in parts {
        if let Part::Frame { at, entry } = part {
            doc.remove_frame(at, entry)?;
        }
    }
    Ok(Some(doc.finish(text)))
}

/// Events for which the file has a handler of ours, with the handler.
pub fn our_hooks(text: &str, at: Keys, shape: Shape) -> Result<Vec<(String, Value)>> {
    let doc = Doc::parse(text)?;
    let slots = doc.slots(at, shape)?;
    Ok(slots
        .into_iter()
        .map(|s| (s.event, value_of(&s.handler)))
        .collect())
}

/// The whole file as a value, for checks.
pub fn parse(text: &str) -> Result<Value> {
    Ok(value_of(&Doc::parse(text)?.object))
}

/// The value below `at`, or null.
pub fn lookup<'a>(value: &'a Value, at: &[&str]) -> &'a Value {
    at.iter()
        .try_fold(value, |v, key| v.get(key))
        .unwrap_or(&Value::Null)
}

struct Doc {
    /// The tree uses weak references to its parents, so the root has to live as long as any node.
    root: CstRootNode,
    object: CstObject,
}

/// A handler of ours and where it sits.
struct Slot {
    event: String,
    handler: CstObject,
    /// The object that holds the matcher.
    holder: CstObject,
    /// False when the holder also has handlers of the user.
    alone: bool,
}

impl Doc {
    /// Comments and trailing commas are fine. Anything looser is a broken file for at least one host.
    fn parse(text: &str) -> Result<Self> {
        let options = ParseOptions {
            allow_comments: true,
            allow_trailing_commas: true,
            allow_loose_object_property_names: false,
            allow_missing_commas: false,
            allow_single_quoted_strings: false,
            allow_hexadecimal_numbers: false,
            allow_unary_plus_numbers: false,
            allow_bare_decimal_point_numbers: false,
            allow_non_finite_numbers: false,
            allow_extended_string_escapes: false,
        };
        let root = CstRootNode::parse(text, &options)
            .map_err(|e| Error::invalid(format!("it does not parse as JSON: {e}")))?;
        let object = root
            .object_value_or_create()
            .ok_or_else(|| Error::invalid("it does not hold a JSON object"))?;
        Ok(Self { root, object })
    }

    fn finish(&self, before: &str) -> String {
        let text = self.root.to_string();
        if before.trim().is_empty() && !text.ends_with('\n') {
            text + "\n"
        } else {
            text
        }
    }

    fn create(&self, at: Keys) -> Result<CstObject> {
        let mut object = self.object.clone();
        for key in at {
            object = match prop(&object, key)? {
                Some(p) => p.object_value().ok_or_else(|| wrong_type(key, "an object"))?,
                None => object
                    .append(key, CstInputValue::Object(Vec::new()))
                    .object_value_or_set(),
            };
        }
        Ok(object)
    }

    fn create_list(&self, at: Keys) -> Result<CstArray> {
        let Some((last, parents)) = at.split_last() else {
            return Err(Error::internal("a list needs a key"));
        };
        list(&self.create(parents)?, last)
    }

    fn find(&self, at: Keys) -> Result<Option<CstObjectProp>> {
        let Some((last, parents)) = at.split_last() else {
            return Ok(None);
        };
        let mut object = self.object.clone();
        for key in parents {
            match prop(&object, key)?.and_then(|p| p.object_value()) {
                Some(next) => object = next,
                None => return Ok(None),
            }
        }
        prop(&object, last)
    }

    fn remove_at(&self, at: Keys) -> Result<bool> {
        let Some(found) = self.find(at)? else {
            return Ok(false);
        };
        found.remove();
        if let Some((_, parents)) = at.split_last() {
            self.prune(parents)?;
        }
        Ok(true)
    }

    /// Remove objects and lists that are empty after a removal, from the inside out.
    fn prune(&self, at: Keys) -> Result<()> {
        let mut at = at;
        while let Some(found) = self.find(at)? {
            let empty = found.object_value().is_some_and(|o| o.properties().is_empty())
                || found.array_value().is_some_and(|a| a.elements().is_empty());
            if !empty {
                break;
            }
            found.remove();
            at = at.split_last().map_or(&[][..], |(_, parents)| parents);
        }
        Ok(())
    }

    fn remove_frame(&self, at: Keys, entry: &Entry) -> Result<()> {
        let object = match at {
            [] => Some(self.object.clone()),
            _ => self.find(at)?.and_then(|p| p.object_value()),
        };
        let Some(object) = object else { return Ok(()) };
        let ours = |p: &CstObjectProp| {
            p.decoded_name()
                .is_some_and(|n| entry.fixed.contains_key(&n) || entry.defaults.contains_key(&n))
        };
        let props = object.properties();
        if props.iter().all(ours) {
            props.into_iter().for_each(CstObjectProp::remove);
            self.prune(at)?;
        }
        Ok(())
    }

    fn add_item(&self, at: Keys, value: &str) -> Result<()> {
        let list = self.create_list(at)?;
        if !list.elements().iter().any(|e| value_of(e) == value) {
            list.append(value.into());
        }
        Ok(())
    }

    fn remove_item(&self, at: Keys, value: &str) -> Result<bool> {
        let Some(list) = self.find(at)?.and_then(|p| p.array_value()) else {
            return Ok(false);
        };
        let found: Vec<_> = list
            .elements()
            .into_iter()
            .filter(|e| value_of(e) == value)
            .collect();
        let any = !found.is_empty();
        found.into_iter().for_each(CstNode::remove);
        if any {
            self.prune(at)?;
        }
        Ok(any)
    }

    /// Our handlers. Anything of another shape belongs to the user and is skipped.
    fn slots(&self, at: Keys, shape: Shape) -> Result<Vec<Slot>> {
        let Some(found) = self.find(at)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        if shape == Shape::List {
            for handler in objects(found.array_value()) {
                let event = value_of(&handler)
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                out.push(Slot {
                    event,
                    holder: handler.clone(),
                    handler,
                    alone: true,
                });
            }
        } else {
            for event in found.object_value().map(|o| o.properties()).unwrap_or_default() {
                let name = event.decoded_name().unwrap_or_default();
                for holder in objects(event.array_value()) {
                    let handlers = match shape {
                        Shape::Grouped => objects(holder.array_value("hooks")),
                        _ => vec![holder.clone()],
                    };
                    let alone = handlers.len() == 1;
                    out.extend(handlers.into_iter().map(|handler| Slot {
                        event: name.clone(),
                        handler,
                        holder: holder.clone(),
                        alone,
                    }));
                }
            }
        }
        out.retain(|s| is_our_hook(&value_of(&s.handler)));
        Ok(out)
    }

    /// Make our handlers below `at` equal to `wanted`. Returns whether one was removed.
    fn sync_hooks(&self, at: Keys, shape: Shape, wanted: &[HookEntry]) -> Result<bool> {
        let mut missing: Vec<&HookEntry> = wanted.iter().collect();
        let mut removed = false;
        for slot in self.slots(at, shape)? {
            if let Some(i) = missing.iter().position(|w| w.event == slot.event) {
                let want = missing.remove(i);
                merge(&slot.handler, &want.handler)?;
                if slot.alone {
                    set_matcher(&slot.holder, want.matcher.as_deref())?;
                }
            } else {
                removed = true;
                slot.handler.remove();
                if shape == Shape::Grouped && objects(slot.holder.array_value("hooks")).is_empty() {
                    slot.holder.remove();
                }
            }
        }
        if removed {
            if shape != Shape::List {
                let events = self.find(at)?.and_then(|p| p.object_value());
                for event in events.map(|o| o.properties()).unwrap_or_default() {
                    if event.array_value().is_some_and(|a| a.elements().is_empty()) {
                        event.remove();
                    }
                }
            }
            self.prune(at)?;
        }
        for want in missing {
            let list = match shape {
                Shape::List => self.create_list(at)?,
                _ => list(&self.create(at)?, want.event)?,
            };
            list.append(input(&new_hook(shape, want)));
            list.ensure_multiline();
        }
        Ok(removed)
    }
}

fn new_hook(shape: Shape, want: &HookEntry) -> Value {
    let mut out = Map::new();
    let matcher = want
        .matcher
        .clone()
        .map(|m| ("matcher".to_owned(), Value::String(m)));
    let handler = want.handler.to_value();
    if shape == Shape::Grouped {
        out.extend(matcher);
        out.insert("hooks".to_owned(), Value::Array(vec![handler]));
    } else {
        if let Value::Object(fields) = handler {
            out.extend(fields);
        }
        out.extend(matcher);
    }
    Value::Object(out)
}

fn set_matcher(holder: &CstObject, want: Option<&str>) -> Result<()> {
    match (prop(holder, "matcher")?, want) {
        (None, None) => {}
        (Some(old), None) => old.remove(),
        (Some(old), Some(want)) => {
            if old.value().is_none_or(|v| value_of(&v) != want) {
                old.set_value(want.into());
            }
        }
        (None, Some(want)) => {
            holder.append("matcher", want.into());
        }
    }
    Ok(())
}

fn merge(object: &CstObject, entry: &Entry) -> Result<()> {
    let old = value_of(object);
    for (key, value) in entry.missing_from(&old) {
        match prop(object, key)? {
            Some(p) => p.set_value(input(value)),
            None => {
                object.append(key, input(value));
            }
        }
    }
    Ok(())
}

/// The property, unless the file names it twice: hosts read the last one and we would edit the first.
fn prop(object: &CstObject, name: &str) -> Result<Option<CstObjectProp>> {
    let named = |p: &CstObjectProp| p.decoded_name().as_deref() == Some(name);
    let mut found = object.properties().into_iter().filter(named);
    let first = found.next();
    if found.next().is_some() {
        return Err(Error::invalid(format!("it has the key `{name}` twice")));
    }
    Ok(first)
}

fn list(object: &CstObject, key: &str) -> Result<CstArray> {
    match prop(object, key)? {
        Some(p) => p.array_value().ok_or_else(|| wrong_type(key, "a list")),
        None => Ok(object
            .append(key, CstInputValue::Array(Vec::new()))
            .array_value_or_set()),
    }
}

fn wrong_type(key: &str, want: &str) -> Error {
    Error::invalid(format!("its `{key}` is not {want}"))
}

fn objects(list: Option<CstArray>) -> Vec<CstObject> {
    let elements = list.map(|a| a.elements()).unwrap_or_default();
    elements.iter().filter_map(CstNode::as_object).collect()
}

fn value_of(node: &(impl Clone + Into<CstNode>)) -> Value {
    node.clone().into().to_serde_value().unwrap_or_default()
}

fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(a) => CstInputValue::Array(a.iter().map(input).collect()),
        Value::Object(o) => CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), input(v))).collect()),
    }
}
