//! Write access to the worktree, without the files that programs outside the sandbox obey (SB-2, SB-2b).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, TryLockError};
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use cm_core::error::Code;
use cm_core::files::read_text;
use cm_core::{Error, Result, text::sha256_hex};
use serde::{Deserialize, Serialize};

/// Agent and editor configuration. Where one exists, the run cannot change it. In the worktree root and in every
/// directory down to the working directory, the run cannot create one either.
const CONFIG_DIRS: &[&str] = &[
    ".claude",
    ".codex",
    ".copilot",
    ".cursor",
    ".gemini",
    ".kiro",
    ".omp",
    ".opencode",
    ".pi",
    ".qwen",
    ".vscode",
    ".zcode",
];

/// Configuration files, with a harmless content for the time of a run when they do not exist.
const CONFIG_FILES: &[(&str, &str)] = &[
    (".mcp.json", "{\"mcpServers\":{}}\n"),
    ("opencode.json", "{}\n"),
    ("opencode.jsonc", "{}\n"),
];

/// Git runs programs that these name. `commondir` redirects git to another configuration, so its stand-in points to
/// the same directory.
const GIT_FILES: &[(&str, &str)] = &[("config", ""), ("config.worktree", ""), ("commondir", ".\n")];
const GIT_DIRS: &[&str] = &["hooks"];
/// Only protected when present. Without them there is no submodule or linked worktree to redirect.
const GIT_OPTIONAL: &[&str] = &["modules", "worktrees"];

/// Files that a program outside the sandbox may execute, or take commands from.
const EXECUTABLE: &[&str] = &[
    ".bazelrc",
    ".envrc",
    ".gitattributes",
    ".justfile",
    ".mise.toml",
    ".npmrc",
    ".pnp.cjs",
    ".pre-commit-config.yaml",
    ".python-version",
    ".tool-versions",
    ".yarnrc.yml",
    "CMakeLists.txt",
    "Cargo.toml",
    "GNUmakefile",
    "Gemfile",
    "Jenkinsfile",
    "Justfile",
    "Makefile",
    "Rakefile",
    "Taskfile.yml",
    "Vagrantfile",
    "build.gradle",
    "build.gradle.kts",
    "build.rs",
    "compose.yaml",
    "conftest.py",
    "docker-compose.yml",
    "flake.nix",
    "gradlew",
    "justfile",
    "lefthook.yml",
    "makefile",
    "mise.toml",
    "mvnw",
    "package.json",
    "pyproject.toml",
    "rust-toolchain.toml",
    "setup.py",
    "shell.nix",
    "tox.ini",
];
/// Directories whose whole content is of that kind.
const EXECUTABLE_DIRS: &[&str] = &[".cargo", ".githooks", ".github", ".husky", ".mise", ".git"];

/// Packages ship editor settings that nothing reads there, and a run must be able to install packages.
const PACKAGES: &str = "node_modules";

/// Most files looked at before and after a run.
const SCAN_MAX: usize = 1_000_000;
/// Each nested configuration costs a mount.
const NESTED_MAX: usize = 500;
/// File times come from a clock that ticks every few milliseconds.
const CLOCK_SLACK: Duration = Duration::from_millis(20);

const JOURNAL: &str = "placeholders.json";

/// What to mount over a writable worktree. Order does not matter.
#[derive(Debug, Default)]
pub struct Protection {
    pub read_only: Vec<PathBuf>,
    /// Writable, but mounted on their own, because the kernel refuses to rename a mount point. Otherwise a run could
    /// move `.git` away and create a new one with its own hooks.
    pub pinned: Vec<PathBuf>,
}

/// One run at a time may write to a worktree, because the stand-ins of one would vanish under the other.
pub struct WriteLock {
    path: PathBuf,
    _file: File,
}

impl WriteLock {
    /// Waits until `give_up` says so.
    pub fn acquire(base: &Path, worktree: &Path, give_up: impl Fn() -> bool) -> Result<Option<Self>> {
        let name = sha256_hex(worktree.as_os_str().as_encoded_bytes());
        let path = base.join(format!("write-{name}.lock"));
        loop {
            match try_lock(&path)? {
                Some(file) => return Ok(Some(Self { path, _file: file })),
                None if give_up() => return Ok(None),
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

fn try_lock(path: &Path) -> io::Result<Option<File>> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Journal {
    lock: PathBuf,
    files: Vec<(PathBuf, String)>,
    dirs: Vec<PathBuf>,
}

/// Removes the stand-ins at the end of the run.
pub struct Placeholders(Journal);

impl Drop for Placeholders {
    fn drop(&mut self) {
        self.0.clean();
    }
}

impl Journal {
    /// Removes only what is still as we made it.
    fn clean(&self) {
        for (path, content) in &self.files {
            let ours = fs::symlink_metadata(path)
                .is_ok_and(|m| m.is_file() && m.len() == content.len() as u64)
                && fs::read_to_string(path).is_ok_and(|text| text == *content);
            if ours {
                let _ = fs::remove_file(path);
            }
        }
        for dir in self.dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// Clean up after a run that died. False when its worktree is in use, so the directory must stay for now.
pub fn recover(dir: &Path, held: Option<&WriteLock>) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(JOURNAL)) else {
        return true;
    };
    let Ok(journal) = serde_json::from_str::<Journal>(&text) else {
        return true;
    };
    if held.is_some_and(|h| h.path == journal.lock) {
        journal.clean();
        return true;
    }
    match try_lock(&journal.lock) {
        Ok(Some(_lock)) => {
            journal.clean();
            true
        }
        _ => false,
    }
}

/// Find the protected paths and create a stand-in for each one that is missing, so that the run cannot create it.
/// `None` when `give_up` says so.
pub fn prepare(
    worktree: &Path,
    cwd: &Path,
    scratch: &Path,
    lock: &WriteLock,
    give_up: impl Fn() -> bool,
) -> Result<Option<(Protection, Placeholders)>> {
    let mut protection = Protection::default();
    let mut journal = Journal {
        lock: lock.path.clone(),
        ..Journal::default()
    };
    let mut wanted: Vec<(PathBuf, Option<&str>)> = vec![(worktree.join(".gitmodules"), Some(""))];
    for dir in cwd.ancestors().take_while(|d| d.starts_with(worktree)) {
        wanted.extend(CONFIG_DIRS.iter().map(|n| (dir.join(n), None)));
        wanted.extend(CONFIG_FILES.iter().map(|(n, c)| (dir.join(n), Some(*c))));
        if dir != worktree {
            protection.pinned.push(dir.to_path_buf());
        }
    }
    let git = worktree.join(".git");
    if kind(&git)?.is_some_and(|m| m.is_dir()) {
        wanted.extend(GIT_DIRS.iter().map(|n| (git.join(n), None)));
        wanted.extend(GIT_FILES.iter().map(|(n, c)| (git.join(n), Some(*c))));
        for name in GIT_OPTIONAL {
            let path = git.join(name);
            if kind(&path)?.is_some() {
                protection.read_only.push(path);
            }
        }
        protection.pinned.push(git);
    } else {
        // The `.git` file of a linked worktree, or no repository at all.
        wanted.push((git, None));
    }

    for (path, content) in wanted {
        if kind(&path)?.is_none() {
            match content {
                Some(text) => journal.files.push((path.clone(), text.to_owned())),
                None => journal.dirs.push(path.clone()),
            }
        }
        protection.read_only.push(path);
    }
    if !protect_nested(worktree, &mut protection, give_up)? {
        return Ok(None);
    }
    // First the journal, then the files, so that a crash in between leaves nothing unknown.
    fs::write(scratch.join(JOURNAL), serde_json::to_vec(&journal)?)?;
    let placeholders = Placeholders(journal);
    for (path, content) in &placeholders.0.files {
        let mut file = File::options().write(true).create_new(true).open(path)?;
        file.write_all(content.as_bytes())?;
    }
    for dir in &placeholders.0.dirs {
        fs::create_dir(dir)?;
    }
    Ok(Some((protection, placeholders)))
}

/// Add the configuration in all other directories of the worktree, and nested repositories. Refuse when a protected
/// file has a second name that the run could write to. False when `give_up` said so.
fn protect_nested(worktree: &Path, protection: &mut Protection, give_up: impl Fn() -> bool) -> Result<bool> {
    let mut fixed = protection.read_only.clone();
    loop {
        match scan(worktree, protection, &give_up)? {
            Scanned::Complete => return Ok(true),
            Scanned::GaveUp => return Ok(false),
            // Their files counted as writable, so look again.
            Scanned::GitDirs(dirs) => {
                for dir in &dirs {
                    pin_above(worktree, dir, protection);
                }
                fixed.extend(dirs);
                protection.read_only.clone_from(&fixed);
            }
        }
    }
}

enum Scanned {
    Complete,
    GaveUp,
    /// Git directories in the worktree with a name of their own, which are not protected yet.
    GitDirs(Vec<PathBuf>),
}

fn scan(worktree: &Path, protection: &mut Protection, give_up: &impl Fn() -> bool) -> Result<Scanned> {
    let known: HashSet<PathBuf> = protection.read_only.iter().cloned().collect();
    let mut linked = Linked::default();
    let (mut pointers, mut links) = (Vec::new(), Vec::new());
    let mut stack = vec![(worktree.to_path_buf(), false, false)];
    let (mut seen, mut nested) = (0_usize, 0_usize);
    while let Some((dir, protected, package)) = stack.pop() {
        if give_up() {
            return Ok(Scanned::GaveUp);
        }
        let entries = match entries(&dir) {
            Ok(entries) => entries,
            // The directory of another user, such as that of a database in a container. In one of our own there may be
            // configuration with a second name that the run could write to.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && !protected && !is_own(&dir) => {
                protection.read_only.push(dir);
                nested += 1;
                continue;
            }
            Err(e) => return Err(unreadable(&dir, &e)),
        };
        for (path, meta) in entries {
            seen += 1;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let mut protected = protected || known.contains(&path);
            if !protected && !package && dir != worktree && is_config(&name) {
                kind(&path)?;
                protection.read_only.push(path.clone());
                protected = true;
                nested += 1;
            }
            if seen > SCAN_MAX || nested > NESTED_MAX {
                return Err(too_many(worktree));
            }
            if meta.is_file() && protected && name == ".git" {
                pointers.push(path.clone());
            }
            if meta.is_symlink() && protected {
                links.push(path);
            } else if meta.is_dir() {
                let package = package || name == PACKAGES;
                stack.push((path, protected, package));
            } else if meta.is_file() && meta.nlink() > 1 {
                linked.add(&meta, path, protected)?;
            }
        }
    }
    let (mut inside, mut outside) = (Vec::new(), Vec::new());
    for pointer in &pointers {
        for (named, real) in git_dirs(pointer) {
            let is_kept = |dir: &Path| protection.read_only.iter().any(|r| dir.starts_with(r));
            match real {
                Some(real) if !named.starts_with(worktree) && !real.starts_with(worktree) => {
                    outside.push(real);
                }
                None if !named.starts_with(worktree) => {}
                _ if is_kept(&named) && real.as_ref().is_none_or(|r| *r == named) => {}
                Some(real) if real == named && real != worktree => inside.push(real),
                // The run could create what is missing, or change a link on the way.
                _ => {
                    return Err(Error::new(
                        Code::Denied,
                        format!(
                            "{} leads to a place that cannot be protected. Run without write, or repair the checkout",
                            pointer.display()
                        ),
                    ));
                }
            }
        }
    }
    if !inside.is_empty() {
        return Ok(Scanned::GitDirs(inside));
    }
    // The mount of the common directory does not cover what is behind its links and hard links.
    for dir in outside {
        if !add_git_configuration(&dir, &mut linked, &mut links, give_up)? {
            return Ok(Scanned::GaveUp);
        }
    }
    for link in links {
        protect_target(worktree, &link, protection, &mut linked)?;
    }
    // A writable mount inside a read-only one would open it again.
    let read_only = &protection.read_only;
    protection
        .pinned
        .retain(|dir| !read_only.iter().any(|r| dir.starts_with(r)));
    Ok(Scanned::Complete)
}

/// A run could move a directory above `path` away and create another one in its place.
fn pin_above(worktree: &Path, path: &Path, protection: &mut Protection) {
    for dir in path.ancestors().skip(1).take_while(|d| *d != worktree) {
        if !protection.pinned.iter().any(|p| p == dir) {
            protection.pinned.push(dir.to_path_buf());
        }
    }
}

/// A link in a protected directory, such as a git hook that leads to a script of the project. The run could change what
/// is behind it, so that becomes read-only as well.
fn protect_target(
    worktree: &Path,
    link: &Path,
    protection: &mut Protection,
    linked: &mut Linked,
) -> Result<()> {
    let refused = || {
        Error::new(
            Code::Denied,
            format!(
                "{} is a link to a place that cannot be protected. Run without write, or replace the link",
                link.display()
            ),
        )
    };
    let named = named_target(link)?;
    let real = match link.canonicalize() {
        Ok(real) => real,
        // The run could create the missing file. Outside the worktree it cannot.
        Err(_) if named.starts_with(worktree) => return Err(refused()),
        Err(_) => return Ok(()),
    };
    let meta = real.symlink_metadata()?;
    if meta.is_file() && meta.nlink() > 1 {
        linked.add(&meta, real.clone(), true)?;
    }
    if !real.starts_with(worktree) && !named.starts_with(worktree) {
        return Ok(());
    }
    if protection.read_only.iter().any(|r| real.starts_with(r)) && real == named {
        return Ok(());
    }
    // With more links on the way, the run could change one of them.
    if real != named || real == worktree {
        return Err(refused());
    }
    pin_above(worktree, &real, protection);
    protection.read_only.push(real);
    Ok(())
}

/// Where a link leads, without looking at links on the way.
fn named_target(link: &Path) -> io::Result<PathBuf> {
    Ok(flat(&link.parent().unwrap_or(link).join(link.read_link()?)))
}

/// The path without `.` and `..`, without looking at links.
fn flat(target: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in target.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

fn is_own(dir: &Path) -> bool {
    dir.metadata()
        .map_or(true, |m| m.uid() == rustix::process::getuid().as_raw())
}

/// What is in `dir`. A file that vanished meanwhile is left out, and any other problem is an error.
fn entries(dir: &Path) -> io::Result<Vec<(PathBuf, fs::Metadata)>> {
    let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let mut out = Vec::new();
    let all = match fs::read_dir(dir) {
        Err(e) if gone(&e) => return Ok(out),
        all => all?,
    };
    for entry in all {
        let entry = entry?;
        match entry.metadata() {
            Err(e) if gone(&e) => {}
            meta => out.push((entry.path(), meta?)),
        }
    }
    Ok(out)
}

fn too_many(dir: &Path) -> Error {
    Error::new(
        Code::Denied,
        format!(
            "{} has too many files to protect its configuration. Run without write",
            dir.display()
        ),
    )
}

fn unreadable(path: &Path, e: &io::Error) -> Error {
    Error::new(
        Code::Denied,
        format!(
            "{} cannot be checked for protected files ({e}). Run without write, or repair its permissions",
            path.display()
        ),
    )
}

/// The directories from which git reads the configuration of the checkout with this `.git` file: the path that the file
/// names, and where it leads, if anywhere. Git follows the file without asking where it leads, so this does the same.
fn git_dirs(pointer: &Path) -> Vec<(PathBuf, Option<PathBuf>)> {
    let follow = |named: PathBuf| {
        let real = named.canonicalize().ok();
        (flat(&named), real)
    };
    let own = read_text(pointer).ok().and_then(|text| {
        let target = text.trim().strip_prefix("gitdir:")?.trim();
        Some(follow(pointer.parent()?.join(target)))
    });
    let common = own.as_ref().and_then(|(_, real)| {
        let dir = real.as_ref()?;
        Some(follow(dir.join(read_text(&dir.join("commondir")).ok()?.trim())))
    });
    own.into_iter().chain(common).collect()
}

/// Add the configuration and the hooks of a repository outside the worktree. False when `give_up` said so.
fn add_git_configuration(
    git: &Path,
    linked: &mut Linked,
    links: &mut Vec<PathBuf>,
    give_up: &impl Fn() -> bool,
) -> Result<bool> {
    let names = GIT_FILES
        .iter()
        .map(|(n, _)| n)
        .chain(GIT_DIRS)
        .chain(GIT_OPTIONAL);
    let mut stack: Vec<_> = names.map(|n| git.join(n)).collect();
    let mut seen = 0_usize;
    while let Some(path) = stack.pop() {
        seen += 1;
        if give_up() {
            return Ok(false);
        }
        if seen > SCAN_MAX {
            return Err(too_many(git));
        }
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(unreadable(&path, &e)),
        };
        if meta.is_dir() {
            let inside = entries(&path).map_err(|e| unreadable(&path, &e))?;
            stack.extend(inside.into_iter().map(|(path, _)| path));
        } else if meta.is_symlink() {
            links.push(path);
        } else if meta.is_file() && meta.nlink() > 1 {
            linked.add(&meta, path, true)?;
        }
    }
    Ok(true)
}

fn is_config(name: &str) -> bool {
    name == ".git" || CONFIG_DIRS.contains(&name) || CONFIG_FILES.iter().any(|(n, _)| *n == name)
}

/// Files with more than one name. A read-only mount protects a name and not the file behind it.
#[derive(Default)]
struct Linked {
    protected: HashMap<(u64, u64), PathBuf>,
    writable: HashMap<(u64, u64), PathBuf>,
}

impl Linked {
    fn add(&mut self, meta: &fs::Metadata, path: PathBuf, protected: bool) -> Result<()> {
        let file = (meta.dev(), meta.ino());
        let (own, other) = if protected {
            (&mut self.protected, &self.writable)
        } else {
            (&mut self.writable, &self.protected)
        };
        if let Some(second) = other.get(&file) {
            let (kept, open) = if protected {
                (&path, second)
            } else {
                (second, &path)
            };
            return Err(Error::new(
                Code::Denied,
                format!(
                    "{} cannot be protected, because {} is a hard link to the same file. Run without write, or \
                     replace the link with a copy",
                    kept.display(),
                    open.display()
                ),
            ));
        }
        own.entry(file).or_insert(path);
        Ok(())
    }
}

/// `None` when the path does not exist. A symlink stops the run, because a mount would protect its target and not
/// the link.
fn kind(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => Err(Error::new(
            Code::Denied,
            format!(
                "{} is a symlink, so it cannot be protected. Run without write, or replace the link",
                path.display()
            ),
        )),
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Files changed since `start` that a program outside may execute, relative and sorted. The flag is false when not every
/// file could be looked at.
///
/// The status change time decides, because a program cannot set it.
pub fn changed_executables(worktree: &Path, start: SystemTime, until: Instant) -> (Vec<String>, bool) {
    let since = start
        .checked_sub(CLOCK_SLACK)
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut stack = vec![(worktree.to_path_buf(), false)];
    let mut seen = 0_usize;
    let mut complete = true;
    while let Some((dir, marked)) = stack.pop() {
        let entries = entries(&dir).unwrap_or_else(|_| {
            // A run cannot hide anything in a directory of another user.
            complete &= !is_own(&dir);
            Vec::new()
        });
        for (path, meta) in entries {
            seen += 1;
            if seen > SCAN_MAX || Instant::now() > until {
                out.sort();
                return (out, false);
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let is_repository = dir == worktree && name == ".git";
            if meta.is_dir() {
                if !is_repository {
                    let marks = EXECUTABLE_DIRS.contains(&&*name) || CONFIG_DIRS.contains(&&*name);
                    stack.push((path.clone(), marked || marks));
                }
                continue;
            }
            let listed = marked
                || EXECUTABLE.contains(&&*name)
                || is_config(&name)
                || (meta.is_file() && meta.mode() & 0o111 != 0);
            let changed = u64::try_from(meta.ctime()).is_ok_and(|secs| {
                let nanos = u32::try_from(meta.ctime_nsec()).unwrap_or_default();
                Duration::new(secs, nanos) >= since
            });
            if listed && changed && !is_repository {
                let rel = path.strip_prefix(worktree).unwrap_or(&path);
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    (out, complete)
}
