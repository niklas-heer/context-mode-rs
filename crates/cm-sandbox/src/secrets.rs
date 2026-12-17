//! Places that no run may see (SB-3), also when the project or a configured directory contains them.

use std::path::{Path, PathBuf};

/// Credentials, relative to the home. A project inside one of them is refused.
const PRIVATE: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".password-store",
    ".netrc",
    ".npmrc",
    ".yarnrc.yml",
    ".pypirc",
    ".pgpass",
    ".my.cnf",
    ".git-credentials",
    ".vault-token",
    ".terraform.d",
    ".m2/settings.xml",
    ".gradle/gradle.properties",
    ".gem/credentials",
    ".bundle/config",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".cargo/config.toml",
    ".config/gcloud",
    ".config/gh",
    ".config/git/credentials",
    ".config/glab-cli",
    ".config/hub",
    ".config/mise",
    ".config/op",
    ".config/rclone",
    ".config/containers/auth.json",
    ".local/share/containers",
    ".local/share/keyrings",
    ".mozilla",
    ".thunderbird",
    ".config/google-chrome",
    ".config/chromium",
    ".config/BraveSoftware",
    ".config/microsoft-edge",
    ".config/vivaldi",
    ".config/opera",
    ".librewolf",
    ".zen",
    "Library/Application Support",
    "Library/Keychains",
];

/// Agents keep logins and transcripts here. Some also keep worktrees here, so a project inside is fine.
const AGENTS: &[&str] = &[
    ".claude",
    ".claude.json",
    ".codex",
    ".copilot",
    ".config/github-copilot",
    ".config/opencode",
    ".local/share/opencode",
    ".gemini",
    ".kiro",
    ".omp",
    ".pi",
    ".qwen",
    ".zcode",
];

pub struct Secrets {
    private: Vec<PathBuf>,
    agents: Vec<PathBuf>,
}

impl Secrets {
    /// `home` is the real home, `data` our own data directory. Only what exists counts, with links resolved.
    pub fn new(home: &Path, data: &Path) -> Self {
        let real = |p: PathBuf| p.canonicalize().ok();
        Self {
            private: PRIVATE
                .iter()
                .map(|s| home.join(s))
                .chain([data.to_path_buf()])
                .filter_map(real)
                .collect(),
            agents: AGENTS.iter().map(|s| home.join(s)).filter_map(real).collect(),
        }
    }

    /// The private place that contains `path`.
    pub fn around(&self, path: &Path) -> Option<&Path> {
        self.private
            .iter()
            .find(|s| path.starts_with(s))
            .map(PathBuf::as_path)
    }

    /// Everything below the visible directory `root` that must be hidden.
    pub fn below<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = &'a Path> {
        self.private
            .iter()
            .chain(&self.agents)
            .map(PathBuf::as_path)
            .filter(move |s| s.starts_with(root))
    }

    /// True when `path`, found below the visible `root`, must not be read.
    pub fn hides(&self, root: &Path, path: &Path) -> bool {
        self.below(root).any(|s| path.starts_with(s))
    }
}
