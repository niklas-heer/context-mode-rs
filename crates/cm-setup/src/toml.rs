//! Edits of Codex's `config.toml` that keep comments and order (SU-3).

use cm_core::{Error, Result};
use serde_json::Value as Json;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::entry::Entry;

/// Write `entry` as `[table.key]`. The same text comes back when everything is in place.
pub fn add(text: &str, table: &str, key: &str, entry: &Entry) -> Result<String> {
    let mut doc = parse(text)?;
    let root = doc.as_table_mut();
    if !root.contains_key(table) {
        let mut parent = Table::new();
        parent.set_implicit(true);
        root.insert(table, Item::Table(parent));
    }
    let inline = root.get(table).is_some_and(Item::is_value);
    let parent = root
        .get_mut(table)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| wrong_type(table))?;
    if !parent.contains_key(key) {
        let new = if inline {
            Item::Value(Value::InlineTable(InlineTable::new()))
        } else {
            Item::Table(Table::new())
        };
        parent.insert(key, new);
    }
    let ours = parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| wrong_type(key))?;
    let old = to_json(ours);
    let missing = entry.missing_from(&old);
    if missing.is_empty() {
        return Ok(text.to_owned());
    }
    for (name, value) in missing {
        let mut value = from_json(value)?;
        // Keep a comment that the user wrote behind the old value.
        if let Some(old) = ours.get(name).and_then(Item::as_value) {
            *value.decor_mut() = old.decor().clone();
        }
        ours.insert(name, Item::Value(value));
    }
    Ok(doc.to_string())
}

/// Take `[table.key]` out. `None` when it was not there.
pub fn remove(text: &str, table: &str, key: &str) -> Result<Option<String>> {
    let mut doc = parse(text)?;
    let root = doc.as_table_mut();
    let Some(parent) = root.get_mut(table).and_then(Item::as_table_like_mut) else {
        return Ok(None);
    };
    if parent.remove(key).is_none() {
        return Ok(None);
    }
    if parent.is_empty() {
        root.remove(table);
    }
    Ok(Some(doc.to_string()))
}

/// The value at `path` as JSON, for checks.
pub fn get(text: &str, path: &[&str]) -> Result<Option<Json>> {
    let doc = parse(text)?;
    let mut item = doc.as_item();
    for key in path {
        match item.get(key) {
            Some(next) => item = next,
            None => return Ok(None),
        }
    }
    Ok(Some(item_to_json(item)))
}

fn parse(text: &str) -> Result<DocumentMut> {
    text.parse::<DocumentMut>()
        .map_err(|e| Error::invalid(format!("it does not parse as TOML: {}", e.message())))
}

fn wrong_type(key: &str) -> Error {
    Error::invalid(format!("its `{key}` is not a table"))
}

fn to_json(table: &dyn TableLike) -> Json {
    Json::Object(
        table
            .iter()
            .map(|(k, v)| (k.to_owned(), item_to_json(v)))
            .collect(),
    )
}

fn item_to_json(item: &Item) -> Json {
    if let Some(table) = item.as_table_like() {
        return to_json(table);
    }
    item.as_value().map_or(Json::Null, value_to_json)
}

fn value_to_json(value: &Value) -> Json {
    match value {
        Value::String(s) => Json::from(s.value().as_str()),
        Value::Integer(i) => Json::from(*i.value()),
        Value::Float(f) => Json::from(*f.value()),
        Value::Boolean(b) => Json::from(*b.value()),
        Value::Array(a) => a.iter().map(value_to_json).collect(),
        Value::InlineTable(t) => to_json(t),
        Value::Datetime(d) => Json::from(d.value().to_string()),
    }
}

fn from_json(value: &Json) -> Result<Value> {
    Ok(match value {
        Json::Bool(b) => (*b).into(),
        Json::Number(n) => n
            .as_i64()
            .ok_or_else(|| Error::internal("only whole numbers go into TOML"))?
            .into(),
        Json::String(s) => s.as_str().into(),
        Json::Array(a) => Value::Array(a.iter().map(from_json).collect::<Result<Array>>()?),
        Json::Object(o) => {
            let mut table = InlineTable::new();
            for (k, v) in o {
                table.insert(k, from_json(v)?);
            }
            Value::InlineTable(table)
        }
        Json::Null => return Err(Error::internal("TOML has no null")),
    })
}
