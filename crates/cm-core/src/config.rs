//! The user's config file, `<home>/config.toml`. A project file can never set these values.

use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub sandbox: SandboxConfig,
    pub fetch: FetchConfig,
    pub policy: PolicyConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxConfig {
    /// Allow `network: true`.
    pub allow_network: bool,
    /// Allow `write: true`.
    pub allow_write: bool,
    /// Run without isolation when no tier is available.
    pub allow_unconfined: bool,
    /// More directories to mount read-only, for toolchains in unusual places.
    pub read_only_paths: Vec<std::path::PathBuf>,
    /// More environment variables to pass through.
    pub pass_env: Vec<String>,
    pub memory_mb: u64,
    pub max_processes: u32,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            allow_network: false,
            allow_write: false,
            allow_unconfined: false,
            read_only_paths: Vec::new(),
            pass_env: Vec::new(),
            memory_mb: 4_096,
            max_processes: 512,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct FetchConfig {
    /// Hosts that the agent's own web fetch tool may open. A leading `*.` covers subdomains.
    pub allow_hosts: Vec<String>,
    /// Private hosts that `ctx_index` may fetch, for example an internal wiki.
    pub allow_private_hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyConfig {
    /// Keep recordings of policy runs.
    pub record: bool,
    pub keep_runs: u32,
    pub keep_bytes: u64,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            record: true,
            keep_runs: 2_000,
            keep_bytes: 16 * 1_048_576,
        }
    }
}

impl Config {
    /// A missing file gives the defaults. A broken file is an error that names the line.
    pub fn load(home: &Path) -> Result<Self> {
        let path = home.join("config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                let line = e.span().map_or(0, |s| {
                    text.get(..s.start).map_or(0, |t| t.matches('\n').count() + 1)
                });
                Error::invalid(format!("{}:{line}: {}", path.display(), e.message()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_file_names_the_line() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(t.path()).unwrap(), Config::default());
        std::fs::write(t.path().join("config.toml"), "[sandbox]\nallow_netwrk = true\n").unwrap();
        let e = Config::load(t.path()).unwrap_err().to_string();
        assert!(e.contains("config.toml:2:"), "{e}");
        assert!(e.contains("allow_netwrk"), "{e}");
    }
}
