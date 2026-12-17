//! Who uses a store, and deleting or setting aside stores that nobody uses.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};

use cm_core::consts::RETENTION_DAYS;
use cm_core::context::now_ms;
use cm_core::project::Project;
use cm_core::{AgentId, Result};

use crate::db::{self, OWNERS, sibling};

const DB: &str = "context.db";
const DAY_MS: i64 = 86_400_000;

/// Marks a store as in use by this process (LC-5). Dropping it removes the mark.
///
/// The file `owners/<id>.json` tells people and `doctor` who it is. The lock is what cleanup relies on, because the
/// system releases it when the process dies in any way.
pub struct Owner {
    path: PathBuf,
    _lock: fs::File,
}

impl Owner {
    pub fn register(project: &Project, agent: AgentId) -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let lock = db::lock_shared(project)?;
        let dir = project.store_dir().join(OWNERS);
        db::private_dir(&dir)?;
        remove_dead(&dir);
        let pid = std::process::id();
        let name = format!("{pid}-{}.json", NEXT.fetch_add(1, Ordering::Relaxed));
        let path = dir.join(name);
        let entry = json!({
            "pid": pid,
            "start": start_time(pid),
            "agent": agent.as_str(),
            "registeredMs": now_ms(),
        });
        let mut file =
            db::private_file(OpenOptions::new().write(true).create(true).truncate(true)).open(&path)?;
        file.write_all(entry.to_string().as_bytes())?;
        Ok(Self { path, _lock: lock })
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Start of a process in clock ticks since boot. Together with the pid it names one process. `None` when the
/// process does not exist or the system has no `/proc`.
fn start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The second field is the program name in parentheses and may contain spaces.
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(19)?.parse().ok()
}

/// Whether the process of an owner file still runs. Only known where `/proc` exists; elsewhere the lock decides.
fn is_alive(file: &Path) -> bool {
    let entry: Option<Value> = fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let Some(entry) = entry else { return false };
    let pid = entry
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok());
    let start = entry.get("start").and_then(Value::as_u64);
    start.is_some() && pid.and_then(start_time) == start
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
}

/// Remove marks of processes that were killed.
fn remove_dead(owners: &Path) {
    if !Path::new("/proc/self/stat").exists() {
        return;
    }
    for file in entries(owners).filter(|f| !is_alive(f)) {
        let _ = fs::remove_file(file);
    }
}

/// Delete unused project stores (SQ-7). Returns the keys that were deleted.
pub fn clean_up(home: &Path, now_ms: i64) -> Result<Vec<String>> {
    let mut out: Vec<String> = entries(&home.join("projects"))
        .filter_map(|dir| {
            let key = dir.file_name()?.to_str()?.to_owned();
            delete_unused(home, &key, &dir, now_ms).then_some(key)
        })
        .collect();
    out.sort();
    Ok(out)
}

/// Everything that opens a store holds its lock shared, so with the exclusive lock nobody has it open, and nobody
/// can open it before the deletion is done.
fn delete_unused(home: &Path, key: &str, dir: &Path, now_ms: i64) -> bool {
    if !dir.join(DB).is_file() || is_recent(dir, now_ms) {
        return false;
    }
    let Ok(lock) = db::lock_file(home, key) else {
        return false;
    };
    if lock.try_lock().is_err() || is_recent(dir, now_ms) || entries(&dir.join(OWNERS)).any(|f| is_alive(&f))
    {
        return false;
    }
    // Only our own files. A damaged store that was set aside stays (SQ-6), and then the directory does too.
    let path = dir.join(DB);
    let gone = fs::remove_file(&path).is_ok();
    for side in ["-wal", "-shm"] {
        let _ = fs::remove_file(sibling(&path, side));
    }
    for file in entries(&dir.join(OWNERS)) {
        let _ = fs::remove_file(file);
    }
    let _ = fs::remove_dir(dir.join(OWNERS));
    let _ = fs::remove_dir(dir);
    gone
}

/// Opening a store creates or removes side files or an owner file, so the newest time of all of them and of their
/// directories is the last use.
fn is_recent(dir: &Path, now_ms: i64) -> bool {
    let db = dir.join(DB);
    let paths = [
        dir.to_owned(),
        dir.join(OWNERS),
        sibling(&db, "-wal"),
        sibling(&db, "-shm"),
        db,
    ];
    let newest = paths.iter().filter_map(|p| modified_ms(p)).max();
    newest.is_none_or(|ms| now_ms.saturating_sub(ms) <= i64::from(RETENTION_DAYS) * DAY_MS)
}

fn modified_ms(path: &Path) -> Option<i64> {
    let time = fs::metadata(path).ok()?.modified().ok()?;
    i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

/// Rename a corrupt store so that a new one is created (SQ-6). `None` when the store is fine.
pub fn set_aside_corrupt(project: &Project) -> Result<Option<PathBuf>> {
    let path = project.db_path();
    if !path.exists() {
        return Ok(None);
    }
    let _lock = db::lock_shared(project)?;
    match db::problem(&path) {
        Ok(None) => return Ok(None),
        Ok(Some(_)) => {}
        Err(e) if e.is_corrupt() => {}
        Err(e) => return Err(e.into_error(&path)),
    }
    Ok(rename(&path).map(Some)?)
}

/// The log goes first: a new database must never find the log of the old one.
fn rename(path: &Path) -> io::Result<PathBuf> {
    let stamp = now_ms();
    let free = (0..1_000)
        .map(|n| sibling(path, &format!(".corrupt-{}", stamp + n)))
        .find(|p| !p.exists());
    let target = free.unwrap_or_else(|| sibling(path, ".corrupt"));
    for side in ["-wal", "-shm"] {
        match fs::rename(sibling(path, side), sibling(&target, side)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    fs::rename(path, &target)?;
    Ok(target)
}
