//! A temporary home with a project, a data directory and planted secrets.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use cm_core::adapter::Env;
use cm_core::config::Config;
use cm_core::exec::{ApprovedExec, ExecOutcome, ExecRequest, Grant, Language, Runner as _, Tier};
use cm_core::project::Project;
use cm_core::{AgentId, CancelToken, RequestCtx, Result, SessionId};
use cm_sandbox::Sandbox;
use tempfile::TempDir;

pub const SECRET: &str = "planted-secret-7f3a";
pub const TIERS: [Tier; 2] = [Tier::Bwrap, Tier::Landlock];

pub struct World {
    _dir: TempDir,
    pub home: PathBuf,
    pub project: PathBuf,
    pub data: PathBuf,
    pub config: Config,
    pub env: Env,
}

impl World {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let project = home.join("work/app");
        let data = home.join(".context-mode-rs");
        for d in [
            ".ssh",
            ".aws",
            ".claude",
            ".context-mode-rs/projects/k",
            "work/app/src",
        ] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        for f in [
            ".ssh/id_ed25519",
            ".aws/credentials",
            ".claude/.credentials.json",
            ".npmrc",
            ".context-mode-rs/projects/k/context.db",
            "outside.txt",
        ] {
            fs::write(home.join(f), SECRET).unwrap();
        }
        fs::write(project.join("a.txt"), "alpha\n").unwrap();
        fs::write(project.join("src/b.txt"), "beta\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-q", "-m", "first commit"]);

        let mut config = Config::default();
        config.sandbox.allow_write = true;
        config.sandbox.allow_network = true;
        // Runtimes of the developer's real home, which is not the home of these tests.
        let mut search = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
        for name in ["node", "bun", "go"] {
            if let Some(bin) = real_tool(name) {
                let root = if bin.ends_with("bin") {
                    bin.parent().unwrap()
                } else {
                    &bin
                };
                config.sandbox.read_only_paths.push(root.to_path_buf());
                search.push(bin);
            }
        }
        let mut vars = BTreeMap::new();
        vars.insert(
            "PATH".to_owned(),
            std::env::join_paths(search).unwrap().into_string().unwrap(),
        );
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
            vars.insert("XDG_RUNTIME_DIR".to_owned(), dir);
        }
        let env = Env {
            vars,
            cwd: project.clone(),
            home: home.clone(),
        };
        Self {
            _dir: dir,
            home,
            project,
            data,
            config,
            env,
        }
    }

    pub fn ctx(&self) -> RequestCtx {
        self.ctx_at(&self.project)
    }

    pub fn ctx_at(&self, cwd: &Path) -> RequestCtx {
        let project = Project::resolve(cwd, &self.data).unwrap();
        RequestCtx::new(AgentId::ClaudeCode, project, SessionId::new("s"), 0)
    }

    pub fn sandbox(&self, tier: Tier) -> Sandbox {
        Sandbox::with_env(Arc::new(self.config.clone()), &binary(), self.env.clone()).only(tier)
    }

    /// `None`, with a message, when the machine lacks the tier.
    pub fn offers(&self, tier: Tier) -> bool {
        let status = self.sandbox(tier).probe(&self.ctx());
        if status.tier == Some(tier) {
            return true;
        }
        eprintln!(
            "SKIPPED: no {} tier here: {}",
            tier.as_str(),
            status.problem.unwrap_or_default()
        );
        false
    }

    pub fn try_run(&self, tier: Tier, request: ExecRequest) -> Result<ExecOutcome> {
        let grant = Grant {
            network: request.network,
            write: request.write,
        };
        let exec = ApprovedExec::from_gate(request, grant);
        self.sandbox(tier).run(&self.ctx(), &exec, &CancelToken::new())
    }

    pub fn run(&self, tier: Tier, request: ExecRequest) -> ExecOutcome {
        self.try_run(tier, request).unwrap()
    }

    pub fn shell(&self, tier: Tier, code: &str) -> ExecOutcome {
        self.run(tier, request(Language::Shell, code))
    }

    pub fn write_shell(&self, code: &str) -> ExecOutcome {
        let request = ExecRequest {
            write: true,
            ..request(Language::Shell, code)
        };
        self.run(Tier::Bwrap, request)
    }

    pub fn has(&self, language: Language) -> bool {
        let found = self.sandbox(Tier::Bwrap).runtime(language).is_some();
        if !found {
            eprintln!("SKIPPED: no {} runtime here", language.as_str());
        }
        found
    }
}

pub fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sandbox-test-init"))
}

pub fn request(language: Language, code: &str) -> ExecRequest {
    ExecRequest {
        language,
        code: code.to_owned(),
        file: None,
        source: None,
        timeout: Duration::from_secs(60),
        network: false,
        write: false,
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        // Its lock file would come and go in the snapshots.
        .args(["-c", "maintenance.auto=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Every file below `dir` with its content, to show that nothing changed.
pub fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                out.insert(path.clone(), Vec::new());
                stack.push(path);
            } else {
                out.insert(path.clone(), fs::read(&path).unwrap_or_default());
            }
        }
    }
    out
}

fn real_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let installs = std::env::home_dir()?.join(".local/share/mise/installs");
    let mut dirs: Vec<_> = std::env::split_paths(&path).collect();
    dirs.push(installs.join(name).join("latest/bin"));
    dirs.iter()
        .filter(|d| d.join(name).is_file() && !d.ends_with("shims"))
        .find_map(|d| d.canonicalize().ok())
}
