//! Private directory of one run on the host: the upper layers of the overlays, or the writable part of the
//! `landlock` tier. A lock that dies with the process marks a directory in use, so the next run can remove what a
//! crash left behind.

use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use cm_core::error::Code;
use cm_core::{Error, Result};

use super::protect;

const PREFIX: &str = "run-";
const LOCK: &str = "lock";
/// A directory without a lock file is being created right now, unless it is older than this.
const YOUNG: Duration = Duration::from_secs(60);

pub struct Scratch {
    dir: PathBuf,
    _lock: File,
}

impl Scratch {
    pub fn create(base: &Path) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(base)
            .map_err(|e| failed(base, &e))?
            .keep();
        let lock = File::create(dir.join(LOCK)).and_then(|f| {
            f.try_lock()?;
            Ok(f)
        });
        let lock = lock.map_err(|e| failed(&dir, &e))?;
        Ok(Self { dir, _lock: lock })
    }

    /// A new directory inside.
    pub fn sub(&self, name: &str) -> Result<PathBuf> {
        let path = self.dir.join(name);
        fs::create_dir(&path).map_err(|e| failed(&path, &e))?;
        Ok(path)
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_tree(&self.dir);
    }
}

/// Where scratch directories live: in our data directory, or in the runtime directory when the project contains the
/// data directory, because an overlay cannot write into its own source.
pub fn base(data: &Path, runtime: Option<&str>, worktree: &Path) -> Result<PathBuf> {
    let data = data.canonicalize().unwrap_or_else(|_| data.to_path_buf());
    let base = if data.starts_with(worktree) {
        let runtime = runtime
            .map(PathBuf::from)
            .filter(|r| r.is_dir() && !r.starts_with(worktree));
        let runtime = runtime.ok_or_else(|| {
            Error::new(
                Code::Io,
                "the data directory is inside the project and XDG_RUNTIME_DIR is not set. Move \
                 CONTEXT_MODE_RS_HOME out of the project",
            )
        })?;
        runtime.join("context-mode-rs-sandbox")
    } else {
        data.join("sandbox")
    };
    private_dir(&base).map_err(|e| failed(&base, &e))?;
    base.canonicalize().map_err(|e| failed(&base, &e))
}

/// Create a directory that only the user can open, or check that an existing one is like that.
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    if let Some(parent) = dir.parent()
        && !parent.is_dir()
    {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    }
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    let own = meta.is_dir() && meta.uid() == rustix::process::getuid().as_raw();
    if !own {
        return Err(io::Error::other("not a directory of this user"));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn failed(path: &Path, e: &io::Error) -> Error {
    Error::new(
        Code::Io,
        format!("the sandbox directory {} cannot be used: {e}", path.display()),
    )
}

/// Remove what dead processes left in `base`. `held` is the write lock that the caller holds.
pub fn sweep(base: &Path, held: Option<&protect::WriteLock>) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let dir = entry.path();
        let dead = match File::open(dir.join(LOCK)) {
            Ok(lock) => lock.try_lock().is_ok(),
            Err(_) => entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|age| age > YOUNG)),
        };
        if dead && protect::recover(&dir, held) {
            remove_tree(&dir);
        }
    }
}

/// Like `remove_dir_all`, also for directories without permissions. Overlayfs and the run itself leave those.
pub fn remove_tree(dir: &Path) {
    if fs::remove_dir_all(dir).is_err() {
        open_up(dir);
        let _ = fs::remove_dir_all(dir);
    }
}

fn open_up(dir: &Path) {
    let _ = fs::set_permissions(dir, Permissions::from_mode(0o700));
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            open_up(&entry.path());
        }
    }
}

/// Bytes on disk below `dir`.
pub fn usage(dir: &Path) -> u64 {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
        .map(|(path, meta)| {
            let own = meta.blocks().saturating_mul(512);
            if meta.is_dir() {
                own.saturating_add(usage(&path))
            } else {
                own
            }
        })
        .fold(0, u64::saturating_add)
}

/// Paths that differ between `lower` and the overlay layer `upper`, relative and sorted. All of `.git` counts as one
/// entry, and a new directory is listed only when it is empty.
pub fn changes(upper: &Path, lower: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect(upper, lower, "", &mut out);
    out
}

fn collect(upper: &Path, lower: &Path, prefix: &str, out: &mut Vec<String>) {
    let mut entries: Vec<_> = fs::read_dir(upper).into_iter().flatten().flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let Ok(meta) = entry.metadata() else { continue };
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let before = lower.join(entry.file_name()).symlink_metadata().ok();
        if meta.is_dir() && before.as_ref().is_none_or(fs::Metadata::is_dir) {
            let len = out.len();
            let mut inside = Vec::new();
            let dir = format!("{name}/");
            collect(&entry.path(), &lower.join(entry.file_name()), &dir, &mut inside);
            if name == ".git" && !inside.is_empty() {
                out.push(name);
            } else {
                out.append(&mut inside);
                if out.len() == len && before.is_none() {
                    out.push(dir);
                }
            }
        } else if !before.is_some_and(|b| same(&b, &meta)) {
            out.push(name);
        }
    }
}

/// Opening a file for writing copies it up, also when nothing is written. The copy keeps the time.
fn same(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    let key = |m: &fs::Metadata| (m.mode(), m.len(), m.mtime(), m.mtime_nsec());
    key(before) == key(after)
}
