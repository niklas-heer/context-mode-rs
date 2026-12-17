//! Which host directories hold programs that a run may use, and where each interpreter is.
//!
//! Only system directories, well-known toolchain directories of the home and the directories in the user's
//! config count. A directory that a checkout controls never does, so a repository cannot supply an interpreter.

use std::path::{Path, PathBuf};

use cm_core::adapter::Env;
use cm_core::exec::Language;
use cm_core::{Error, Result, error::Code};

/// Directories that belong to the operating system or its package manager.
pub const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/opt",
    "/nix/store",
    "/gnu/store",
    "/run/current-system",
    "/home/linuxbrew/.linuxbrew",
];

/// Toolchain directories, relative to the home. Directories that also hold credentials or private configuration
/// (`.cargo`, `.config/mise`, `.npm`) are named by their harmless parts only.
const TOOLCHAINS: &[&str] = &[
    ".asdf",
    ".bun/bin",
    ".cargo/bin",
    ".cargo/git",
    ".cargo/registry",
    ".deno/bin",
    ".fnm",
    ".local/bin",
    ".local/share/fnm",
    ".local/share/mise/installs",
    ".local/share/mise/shims",
    ".local/share/uv/python",
    ".local/share/uv/tools",
    ".nodenv",
    ".nvm",
    ".pyenv",
    ".rbenv",
    ".rustup",
    ".rvm",
    ".sdkman/candidates",
    ".volta/bin",
    ".volta/tools",
    "go/bin",
    "go/pkg",
];

const MISE_SHIMS: &str = ".local/share/mise/shims";
const MISE_INSTALLS: &str = ".local/share/mise/installs";

/// A directory that a run sees read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// Where it appears.
    pub path: PathBuf,
    /// The directory behind it, with links resolved.
    pub real: PathBuf,
}

pub struct Toolbox {
    /// Real path of the user's home.
    pub home: PathBuf,
    /// Toolchains of the home and directories from the config. System directories are not listed.
    pub roots: Vec<Root>,
    /// `PATH` of a run: real, visible and trusted directories.
    pub search: Vec<PathBuf>,
}

impl Toolbox {
    /// `untrusted` are the worktrees of the project.
    pub fn new(env: &Env, extra: &[PathBuf], untrusted: &[PathBuf]) -> Result<Self> {
        let home = env.home.canonicalize().ok().filter(|h| h.parent().is_some());
        let home =
            home.ok_or_else(|| Error::new(Code::NoProject, "the home directory is not known. Set HOME"))?;
        let configured = extra.iter().map(|p| match p.strip_prefix("~") {
            Ok(rest) => home.join(rest),
            Err(_) => p.clone(),
        });
        let roots = TOOLCHAINS
            .iter()
            .map(|t| home.join(t))
            .chain(configured.filter(|p| p.is_absolute()))
            .filter_map(|path| {
                let real = path.canonicalize().ok()?;
                Some(Root { path, real })
            })
            .collect();
        let mut toolbox = Self {
            home,
            roots,
            search: Vec::new(),
        };
        toolbox.search = toolbox.search_path(env, untrusted);
        Ok(toolbox)
    }

    /// The interpreter for `language` as a path below a directory of [`Self::search`].
    pub fn find(&self, language: Language) -> Option<PathBuf> {
        programs(language).iter().find_map(|name| self.program(name))
    }

    /// One line that names what is missing.
    #[cfg(target_os = "linux")]
    pub fn missing(language: Language) -> Error {
        Error::new(
            Code::NoRuntime,
            format!(
                "no {} runtime found. Looked for {} in PATH, outside the project. Install it, or add its directory \
                 to sandbox.read_only_paths",
                language.as_str(),
                programs(language).join(", ")
            ),
        )
    }

    fn program(&self, name: &str) -> Option<PathBuf> {
        self.search.iter().map(|dir| dir.join(name)).find(|path| {
            let real = path.canonicalize().ok();
            real.is_some_and(|r| is_executable(&r) && self.is_visible(&r) && self.is_trusted(&r))
        })
    }

    fn search_path(&self, env: &Env, untrusted: &[PathBuf]) -> Vec<PathBuf> {
        let path = env.var("PATH").unwrap_or("/usr/local/bin:/usr/bin:/bin");
        let shims = self.home.join(MISE_SHIMS);
        let mut out: Vec<PathBuf> = Vec::new();
        for dir in std::env::split_paths(path).filter(|d| d.is_absolute()) {
            if untrusted.iter().any(|root| dir.starts_with(root)) {
                continue;
            }
            let Ok(real) = dir.canonicalize() else { continue };
            // A mise shim starts mise, which needs a config file that a run does not see.
            let dirs = if real == shims {
                self.mise_tools()
            } else {
                vec![real]
            };
            for dir in dirs {
                let usable = !untrusted.iter().any(|root| dir.starts_with(root))
                    && self.is_visible(&dir)
                    && self.is_trusted(&dir);
                if usable && !out.contains(&dir) {
                    out.push(dir);
                }
            }
        }
        out
    }

    /// Program directories of the newest version of each tool that mise installed.
    fn mise_tools(&self) -> Vec<PathBuf> {
        let tools = std::fs::read_dir(self.home.join(MISE_INSTALLS))
            .into_iter()
            .flatten();
        let mut dirs: Vec<_> = tools
            .flatten()
            .filter_map(|tool| {
                let latest = tool.path().join("latest").canonicalize().ok()?;
                let bin = latest.join("bin");
                Some(if bin.is_dir() { bin } else { latest })
            })
            .collect();
        dirs.sort();
        dirs
    }

    fn is_visible(&self, real: &Path) -> bool {
        SYSTEM.iter().any(|s| real.starts_with(s)) || self.roots.iter().any(|r| real.starts_with(&r.real))
    }

    /// False for anything inside a git checkout, unless the checkout is the toolchain itself, as with nvm.
    fn is_trusted(&self, real: &Path) -> bool {
        let known = |dir: &Path| {
            SYSTEM.iter().any(|s| dir.starts_with(s))
                || TOOLCHAINS.iter().any(|t| dir.starts_with(self.home.join(t)))
        };
        // Some sandboxes leave an empty `.git` behind. Anything else of that name counts, also when git would refuse it.
        let has_git = |dir: &Path| {
            let git = dir.join(".git");
            let empty = || std::fs::read_dir(&git).is_ok_and(|mut entries| entries.next().is_none());
            git.symlink_metadata().is_ok() && !empty()
        };
        !real
            .ancestors()
            .take_while(|dir| *dir != self.home)
            .any(|dir| !known(dir) && has_git(dir))
    }
}

const fn programs(language: Language) -> &'static [&'static str] {
    match language {
        Language::Shell => &["bash", "sh"],
        Language::Python => &["python3", "python"],
        Language::Javascript => &["node", "bun", "deno"],
        Language::Typescript => &["bun", "deno", "node"],
        Language::Powershell => &["pwsh"],
        Language::Ruby => &["ruby"],
        Language::Perl => &["perl"],
        Language::Go => &["go"],
        Language::Php => &["php"],
        Language::Lua => &["lua", "lua5.4", "lua5.3", "luajit"],
        Language::Morrow => &[],
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}
