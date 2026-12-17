//! An isolated home, data directory and git project for one test.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

use crate::proc::{self, Finished};
use crate::{binary, cli};

/// Only system directories, so the runtimes are those of the machine and not of the user's tool manager.
const SYSTEM_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

pub struct World {
    root: TempDir,
    pub home: PathBuf,
    /// `CONTEXT_MODE_RS_HOME`.
    pub data: PathBuf,
    pub project: PathBuf,
    env: BTreeMap<String, String>,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// With a git repository that has one commit.
    pub fn new() -> Self {
        let world = Self::without_git();
        world.init_repo(&world.project);
        world
    }

    pub fn without_git() -> Self {
        let root = tempfile::Builder::new().prefix("cmrs-").tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let dir = |name: &str| {
            let path = base.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let home = dir("home");
        let project = dir("work/app");
        let data = base.join("data");
        let mut env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!("{}:{SYSTEM_PATH}", dir("bin").display()),
            ),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ("TZ".to_owned(), "UTC".to_owned()),
            ("SHELL".to_owned(), "/bin/sh".to_owned()),
            ("USER".to_owned(), "tester".to_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ]);
        for (name, path) in [
            ("HOME", &home),
            ("CONTEXT_MODE_RS_HOME", &data),
            ("CODEX_HOME", &home.join(".codex")),
            ("TMPDIR", &dir("tmp")),
        ] {
            env.insert(name.to_owned(), path.display().to_string());
        }
        // The user's service manager gives the memory and process limits (SB-6). It holds no agent configuration.
        if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
            env.insert("XDG_RUNTIME_DIR".to_owned(), runtime);
        }
        Self {
            root,
            home,
            data,
            project,
            env,
        }
    }

    /// A path next to the home and the project, outside both.
    pub fn outside(&self, rel: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(rel)
    }

    /// A fake program first on `PATH`.
    pub fn program(&self, name: &str, script: &str) -> PathBuf {
        let path = self.outside("bin").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    pub fn set_env(&mut self, name: &str, value: impl Into<String>) {
        self.env.insert(name.to_owned(), value.into());
    }

    pub fn unset_env(&mut self, name: &str) {
        self.env.remove(name);
    }

    /// Writes a file of the project and gives its path.
    pub fn file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        write(&self.project.join(rel), content)
    }

    pub fn home_file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        write(&self.home.join(rel), content)
    }

    /// The user's own `config.toml`.
    pub fn config(&self, toml: &str) {
        write(&self.data.join("config.toml"), toml);
    }

    /// Our binary with a clean environment, in the project.
    pub fn command<S: AsRef<std::ffi::OsStr>>(&self, args: &[S]) -> Command {
        let mut command = Command::new(binary::path());
        command.args(args);
        self.isolate(&mut command);
        command
    }

    /// Our MCP server as `agent` starts it for the project in `dir`.
    pub fn server(&self, agent: &str, dir: &Path) -> Command {
        let mut args = cli::mcp(agent);
        if agent == "vscode" {
            args.extend(["--workspace".to_owned(), dir.display().to_string()]);
        }
        let mut command = self.command(&args);
        command.current_dir(dir);
        if agent == "claude-code" {
            command.env("CLAUDE_PROJECT_DIR", dir);
        }
        command
    }

    /// Gives `command` this world's environment and nothing else.
    pub fn isolate(&self, command: &mut Command) {
        command.env_clear().envs(&self.env).current_dir(&self.project);
    }

    /// Runs our binary to its end without input.
    #[track_caller]
    pub fn run<S: AsRef<std::ffi::OsStr>>(&self, args: &[S]) -> Finished {
        proc::run(self.command(args), b"")
    }

    /// One raw hook event.
    #[track_caller]
    pub fn hook_bytes(&self, agent: &str, input: &[u8]) -> Finished {
        proc::run(self.command(&cli::hook(agent)), input)
    }

    #[track_caller]
    pub fn hook(&self, agent: &str, event: &Value) -> Finished {
        self.hook_bytes(agent, event.to_string().as_bytes())
    }

    #[track_caller]
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        self.isolate(&mut command);
        command
            .current_dir(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.test"])
            .args(["-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
            // A commit starts it in the background, where it creates and removes files.
            .args(["-c", "maintenance.auto=false"])
            .args(args);
        proc::run(command, b"").ok()
    }

    pub fn init_repo(&self, dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        self.git(dir, &["init", "--quiet"]);
        self.git(dir, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    }

    /// A linked worktree of the project, outside its directory.
    pub fn worktree(&self, name: &str) -> PathBuf {
        let path = self.outside("trees").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        self.git(
            &self.project,
            &["worktree", "add", "--quiet", "-b", name, path.to_str().unwrap()],
        );
        path
    }

    /// Directories of all project stores.
    pub fn stores(&self) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(self.data.join("projects"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("context.db").is_file())
            .collect();
        found.sort();
        found
    }

    #[track_caller]
    pub fn only_store(&self) -> PathBuf {
        let stores = self.stores();
        assert_eq!(stores.len(), 1, "expected one project store, found {stores:?}");
        stores[0].clone()
    }

    /// Every file below the data directory that contains `needle`, the database and its log included.
    pub fn data_files_with(&self, needle: &str) -> Vec<PathBuf> {
        files_below(&self.data)
            .into_iter()
            .filter(|p| {
                let bytes = std::fs::read(p).unwrap_or_default();
                bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
            })
            .collect()
    }
}

pub fn write(path: &Path, content: impl AsRef<[u8]>) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    path.to_path_buf()
}

/// Regular files below `dir`, links not followed, sorted.
pub fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => open.push(entry.path()),
                Ok(t) if t.is_file() => found.push(entry.path()),
                _ => {}
            }
        }
    }
    found.sort();
    found
}

/// Path and content of every file below `dir`, to compare two moments.
pub fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    files_below(dir)
        .into_iter()
        .map(|p| (p.clone(), std::fs::read(p).unwrap_or_default()))
        .collect()
}
