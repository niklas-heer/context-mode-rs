//! What the files held before we wrote to them, so that a removal can give it back (SU-2).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cm_core::text::sha256_hex;
use cm_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::files;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    /// `None` when there was no file.
    pub before: Option<String>,
    /// Hash of what we wrote. The original is valid only while the file still holds that.
    written: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Originals(BTreeMap<PathBuf, Original>);

impl Originals {
    pub fn path(home: &Path) -> PathBuf {
        home.join("setup").join("originals.json")
    }

    pub fn load(home: &Path) -> Result<Self> {
        let path = Self::path(home);
        let Some(text) = files::read(&path)? else {
            return Ok(Self::default());
        };
        serde_json::from_str(&text).map_err(|e| {
            Error::invalid(format!(
                "{}: {e}. Delete the file. A removal then takes out only our entries",
                path.display()
            ))
        })
    }

    /// The original of a file that still holds what we wrote.
    pub fn get(&self, path: &Path, current: &str) -> Option<&Original> {
        let found = self.0.get(path)?;
        (found.written == sha256_hex(current.as_bytes())).then_some(found)
    }

    /// The original of a file, whatever the file holds now.
    pub fn any(&self, path: &Path) -> Option<&Original> {
        self.0.get(path)
    }

    pub fn set(&mut self, path: &Path, before: Option<&str>, written: &str) {
        let original = Original {
            before: before.map(str::to_owned),
            written: sha256_hex(written.as_bytes()),
        };
        self.0.insert(path.to_path_buf(), original);
    }

    pub fn forget(&mut self, path: &Path) {
        self.0.remove(path);
    }

    /// `None` when there is nothing to remember.
    pub fn to_text(&self) -> Result<Option<String>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::to_string_pretty(&self.0)?))
    }
}
