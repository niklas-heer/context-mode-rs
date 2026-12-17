//! Tool arguments. The schema in the catalogue is the single list of known fields.

use cm_core::error::Code;
use cm_core::{Error, Result};
use serde_json::{Map, Value};

use crate::catalog;

pub struct Args<'a> {
    fields: Option<&'a Map<String, Value>>,
}

impl<'a> Args<'a> {
    /// `tool` must be in the catalogue. Fields outside its schema are refused (MC-6).
    pub fn new(tool: &str, value: &'a Value) -> Result<Self> {
        let fields = match value {
            Value::Null => None,
            Value::Object(map) => Some(map),
            _ => return Err(Error::invalid("the arguments must be a JSON object")),
        };
        let known = catalog::fields(tool);
        let unknown = fields
            .into_iter()
            .flat_map(Map::keys)
            .find(|k| !known.contains(&k.as_str()));
        if let Some(name) = unknown {
            let fix = if known.is_empty() {
                format!("{tool} takes no arguments")
            } else {
                format!("{tool} takes: {}", known.join(", "))
            };
            return Err(Error::new(
                Code::UnknownField,
                format!("`{}` is not a field. {fix}", cm_core::text::prefix(name, 80)),
            ));
        }
        Ok(Self { fields })
    }

    /// `null` counts as absent, because some models fill in every field.
    pub fn get(&self, name: &str) -> Option<&'a Value> {
        self.fields?.get(name).filter(|v| !v.is_null())
    }

    pub fn text(&self, name: &str) -> Result<Option<&'a str>> {
        self.get(name)
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| Error::invalid(format!("`{name}` must be a string")))
            })
            .transpose()
    }

    /// Like [`Self::text`], but a blank string counts as absent.
    pub fn filled(&self, name: &str) -> Result<Option<&'a str>> {
        Ok(self.text(name)?.map(str::trim).filter(|s| !s.is_empty()))
    }

    pub fn flag(&self, name: &str) -> Result<bool> {
        self.get(name).map_or(Ok(false), |v| {
            v.as_bool()
                .ok_or_else(|| Error::invalid(format!("`{name}` must be true or false")))
        })
    }

    pub fn number(&self, name: &str) -> Result<Option<u64>> {
        self.get(name)
            .map(|v| {
                v.as_u64()
                    .ok_or_else(|| Error::invalid(format!("`{name}` must be a whole number, 0 or more")))
            })
            .transpose()
    }

    /// At most `max` strings. Absent gives an empty list.
    pub fn list(&self, name: &str, max: usize) -> Result<Vec<&'a str>> {
        let wrong = || Error::invalid(format!("`{name}` must be a list of strings"));
        let Some(value) = self.get(name) else {
            return Ok(Vec::new());
        };
        let items = value.as_array().ok_or_else(wrong)?;
        if items.len() > max {
            return Err(Error::invalid(format!(
                "`{name}` has {} entries. Send at most {max} per call",
                items.len()
            )));
        }
        items.iter().map(|v| v.as_str().ok_or_else(wrong)).collect()
    }

    /// One of `choices`, each with the name the model uses.
    pub fn choice<T: Copy>(&self, name: &str, choices: &[(&str, T)]) -> Result<Option<T>> {
        let Some(given) = self.filled(name)? else {
            return Ok(None);
        };
        choices
            .iter()
            .find(|(n, _)| *n == given)
            .map(|(_, v)| Some(*v))
            .ok_or_else(|| {
                let known: Vec<_> = choices.iter().map(|(n, _)| *n).collect();
                Error::invalid(format!(
                    "`{name}` is `{}`. Use one of: {}",
                    cm_core::text::prefix(given, 80),
                    known.join(", ")
                ))
            })
    }
}
