//! Which project a request belongs to.
//!
//! All worktrees of one repository share a store, so the key is the git common directory. `.git` files are
//! attacker-controlled content of a checkout: a pointer is followed only when the target points back
//! (`docs/behavior.md`, SQ-2). Otherwise a repository could name another project's store.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::consts::HOME_ENV;
use crate::error::{Code, Error, Result};
use crate::text::sha256_hex;

/// A resolved project. All paths are real paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// First 24 hex digits of the hash of the common directory (or of `worktree` without git).
    pub key: String,
    /// Root of the checkout the request came from.
    pub worktree: PathBuf,
    /// The git common directory, when there is one.
    pub git_common_dir: Option<PathBuf>,
    /// Where the request started. Inside `worktree`.
    pub cwd: PathBuf,
    /// Data directory of the program.
    pub home: PathBuf,
}

impl Project {
    /// Resolve the project of `cwd`. Does not start a process.
    pub fn resolve(cwd: &Path, home: &Path) -> Result<Self> {
        let cwd = cwd.canonicalize().map_err(|e| {
            Error::new(
                Code::NoProject,
                format!("working directory {} is not available ({e})", cwd.display()),
            )
        })?;
        for dir in cwd.ancestors() {
            if let Some(common) = common_dir(dir) {
                return Ok(Self {
                    key: key_of(&common),
                    worktree: dir.to_path_buf(),
                    git_common_dir: Some(common),
                    cwd,
                    home: home.to_path_buf(),
                });
            }
        }
        Ok(Self {
            key: key_of(&cwd),
            worktree: cwd.clone(),
            git_common_dir: None,
            cwd,
            home: home.to_path_buf(),
        })
    }

    /// Directory of this project's store.
    pub fn store_dir(&self) -> PathBuf {
        self.home.join("projects").join(&self.key)
    }

    pub fn db_path(&self) -> PathBuf {
        self.store_dir().join("context.db")
    }

    /// Real paths of every worktree that git has registered and that points back to this repository.
    pub fn worktrees(&self) -> Vec<PathBuf> {
        let mut out = vec![self.worktree.clone()];
        let Some(common) = &self.git_common_dir else {
            return out;
        };
        if common.file_name().is_some_and(|n| n == ".git") {
            out.extend(common.parent().map(Path::to_path_buf));
        }
        let linked = std::fs::read_dir(common.join("worktrees"))
            .into_iter()
            .flatten()
            .flatten();
        for entry in linked {
            let Some(dot_git) = read_path(&entry.path().join("gitdir"), &entry.path()) else {
                continue;
            };
            let Some(root) = dot_git.parent().and_then(|p| p.canonicalize().ok()) else {
                continue;
            };
            if linked_common_dir(&root.join(".git"), &root).as_ref() == Some(common) {
                out.push(root);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Resolve `path` (relative to `cwd`) and require that it lies inside a worktree of this project.
    ///
    /// The check is by path component after following links. Callers that open the file afterwards must open the
    /// returned path and not the input.
    pub fn contain(&self, path: &Path) -> Result<PathBuf> {
        let joined = self.cwd.join(path);
        let real = joined.canonicalize().map_err(|e| {
            Error::new(
                Code::NotFound,
                format!("{} cannot be opened ({e})", path.display()),
            )
        })?;
        if self.worktrees().iter().any(|root| real.starts_with(root)) {
            Ok(real)
        } else {
            Err(Error::new(
                Code::Outside,
                format!("{} is outside the project", path.display()),
            ))
        }
    }

    /// `path` relative to the worktree with `/` separators, for labels.
    pub fn display_path(&self, path: &Path) -> String {
        let rel = path.strip_prefix(&self.worktree).unwrap_or(path);
        let parts: Vec<_> = rel
            .components()
            .filter(|c| !matches!(c, Component::RootDir))
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let lead = if rel.is_absolute() { "/" } else { "" };
        format!("{lead}{}", parts.join("/"))
    }
}

/// `$CONTEXT_MODE_RS_HOME`, else `~/.context-mode-rs`.
pub fn data_home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        let dir = PathBuf::from(dir);
        if dir.is_absolute() {
            return Ok(dir);
        }
        return Err(Error::invalid(format!("{HOME_ENV} must be an absolute path")));
    }
    user_home().map(|h| h.join(".context-mode-rs"))
}

pub fn user_home() -> Result<PathBuf> {
    std::env::home_dir()
        .filter(|h| h.is_absolute())
        .ok_or_else(|| Error::new(Code::NoProject, "the home directory is not known. Set HOME"))
}

fn key_of(path: &Path) -> String {
    let mut hash = sha256_hex(path.as_os_str().as_encoded_bytes());
    hash.truncate(24);
    hash
}

/// Whether `dir` is the root of a checkout. An empty `.git` directory is none: some sandboxes leave one behind.
pub fn is_checkout(dir: &Path) -> bool {
    common_dir(dir).is_some()
}

/// The git common directory, when `dir` is the root of a checkout.
fn common_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    let meta = dot_git.symlink_metadata().ok()?;
    if meta.is_dir() {
        is_git_dir(&dot_git).then_some(dot_git)
    } else if meta.is_file() {
        linked_common_dir(&dot_git, dir)
    } else {
        None
    }
}

fn is_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir()
}

/// Read a file that holds one path, resolved against `base`.
fn read_path(file: &Path, base: &Path) -> Option<PathBuf> {
    let text = crate::files::read_text(file).ok()?;
    let line = text.lines().next()?.trim();
    (!line.is_empty()).then(|| base.join(line))
}

/// The common directory behind a `.git` file, if the target confirms that `root` belongs to it.
fn linked_common_dir(dot_git: &Path, root: &Path) -> Option<PathBuf> {
    let text = crate::files::read_text(dot_git).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let git_dir = root.join(target).canonicalize().ok()?;
    let same = |p: PathBuf| p.canonicalize().ok() == dot_git.canonicalize().ok();

    // Linked worktree: `<common>/worktrees/<name>/gitdir` names our `.git` file. A checkout could bring such a
    // directory itself and name any repository as the common one, so the place counts too.
    if let Some(common) = read_path(&git_dir.join("commondir"), &git_dir) {
        let confirmed = read_path(&git_dir.join("gitdir"), &git_dir).is_some_and(same);
        let common = common.canonicalize().ok()?;
        let registered = git_dir.parent() == Some(common.join("worktrees").as_path());
        return (confirmed && registered && is_git_dir(&common)).then_some(common);
    }
    // Submodule or separate git dir: `core.worktree` names our root.
    let config = crate::files::read_text(&git_dir.join("config")).ok()?;
    let worktree = config.lines().find_map(|l| {
        let (key, value) = l.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("worktree")
            .then(|| value.trim().trim_matches('"').to_owned())
    })?;
    let confirmed = git_dir.join(worktree).canonicalize().ok()? == root.canonicalize().ok()?;
    (confirmed && is_git_dir(&git_dir)).then_some(git_dir)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn repo(dir: &Path) {
        fs::create_dir_all(dir.join(".git/objects")).unwrap();
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    fn link(repo: &Path, tree: &Path, name: &str) {
        let meta = repo.join(".git/worktrees").join(name);
        fs::create_dir_all(&meta).unwrap();
        fs::create_dir_all(tree).unwrap();
        fs::write(meta.join("commondir"), "../..\n").unwrap();
        fs::write(meta.join("gitdir"), format!("{}\n", tree.join(".git").display())).unwrap();
        fs::write(tree.join(".git"), format!("gitdir: {}\n", meta.display())).unwrap();
    }

    #[test]
    fn worktrees_of_one_repository_share_a_key() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        repo(&root.join("a"));
        link(&root.join("a"), &root.join("b"), "b");
        fs::create_dir_all(root.join("a/src")).unwrap();
        let home = root.join("home");
        let a = Project::resolve(&root.join("a/src"), &home).unwrap();
        let b = Project::resolve(&root.join("b"), &home).unwrap();
        assert_eq!(a.key, b.key);
        assert_ne!(a.worktree, b.worktree);
        assert_eq!(a.worktrees(), b.worktrees());
        fs::write(root.join("b/x.txt"), "x").unwrap();
        assert!(a.contain(&root.join("b/x.txt")).is_ok());
    }

    #[test]
    fn a_forged_git_pointer_does_not_reach_another_project() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        repo(&root.join("victim"));
        link(&root.join("victim"), &root.join("tree"), "tree");
        let victim = Project::resolve(&root.join("victim"), &root).unwrap();
        for target in ["victim/.git", "victim/.git/worktrees/tree"] {
            let evil = root.join("evil");
            fs::create_dir_all(&evil).unwrap();
            fs::write(
                evil.join(".git"),
                format!("gitdir: {}\n", root.join(target).display()),
            )
            .unwrap();
            let p = Project::resolve(&evil, &root).unwrap();
            assert_ne!(p.key, victim.key, "{target}");
            assert_eq!(p.git_common_dir, None);
        }
        // A checkout that brings its own registration.
        let evil = root.join("evil");
        fs::create_dir_all(evil.join("meta")).unwrap();
        fs::write(evil.join(".git"), "gitdir: meta\n").unwrap();
        fs::write(
            evil.join("meta/gitdir"),
            format!("{}\n", evil.join(".git").display()),
        )
        .unwrap();
        let common = root.join("victim/.git");
        fs::write(evil.join("meta/commondir"), format!("{}\n", common.display())).unwrap();
        let p = Project::resolve(&evil, &root).unwrap();
        assert_ne!(p.key, victim.key);
        assert_eq!(p.git_common_dir, None);
    }

    #[test]
    fn containment_is_by_component_and_follows_links() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        repo(&root.join("app"));
        fs::create_dir_all(root.join("app-secret")).unwrap();
        fs::write(root.join("app-secret/k"), "k").unwrap();
        fs::write(root.join("app/..data"), "ok").unwrap();
        std::os::unix::fs::symlink(root.join("app-secret/k"), root.join("app/link")).unwrap();
        let p = Project::resolve(&root.join("app"), &root).unwrap();
        assert!(p.contain(Path::new("..data")).is_ok());
        assert_eq!(
            p.contain(Path::new("../app-secret/k")).unwrap_err().code,
            Code::Outside
        );
        assert_eq!(p.contain(Path::new("link")).unwrap_err().code, Code::Outside);
    }
}
