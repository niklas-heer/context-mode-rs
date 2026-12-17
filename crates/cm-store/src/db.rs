//! Opening the database file, file permissions, and errors.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags};

use cm_core::error::{Code, Error};
use cm_core::project::Project;

use crate::schema;

/// Directory of the owner files inside a store directory.
pub const OWNERS: &str = "owners";

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// SQLite's own waiting sleeps up to 100 ms between two looks. A process that writes in a loop leaves gaps that are much
/// shorter, so others would wait until they give up.
const LOOK_AGAIN: Duration = Duration::from_millis(1);

/// Wait for other writers up to `BUSY_TIMEOUT`.
pub fn wait_for_others(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.busy_handler(Some(|tries: i32| {
        std::thread::sleep(LOOK_AGAIN);
        u128::from(tries.unsigned_abs()) < BUSY_TIMEOUT.as_millis() / LOOK_AGAIN.as_millis()
    }))
}

/// Between two write transactions of one long job: everybody who waits gets to look.
pub fn let_others_write() {
    std::thread::sleep(3 * LOOK_AGAIN);
}

/// SQLite errors stay typed until the edge of the crate, where the path and the fix are added.
#[derive(Debug)]
pub enum Fail {
    Sql(rusqlite::Error),
    Core(Error),
}

pub type Sql<T> = Result<T, Fail>;

impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Self::Core(e)
    }
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Self::Core(e.into())
    }
}

impl Fail {
    pub fn is_corrupt(&self) -> bool {
        let code = match self {
            Self::Sql(e) => e.sqlite_error_code(),
            Self::Core(e) => return e.code == Code::DbCorrupt,
        };
        matches!(code, Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
    }

    pub fn into_error(self, path: &Path) -> Error {
        if self.is_corrupt() {
            return corrupt(path);
        }
        match self {
            Self::Core(e) => e,
            Self::Sql(e) => match e.sqlite_error_code() {
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                    Error::new(Code::Io, "the store was busy for too long. Try the call again")
                }
                Some(
                    ErrorCode::CannotOpen
                    | ErrorCode::ReadOnly
                    | ErrorCode::DiskFull
                    | ErrorCode::SystemIoFailure
                    | ErrorCode::PermissionDenied,
                ) => Error::new(
                    Code::Io,
                    format!(
                        "the store {} cannot be used ({e}). Check its permissions and the free disk space",
                        path.display()
                    ),
                ),
                _ => Error::internal(format!("store: {e}")),
            },
        }
    }
}

pub fn corrupt(path: &Path) -> Error {
    Error::new(
        Code::DbCorrupt,
        format!(
            "the store {} is damaged. Run `context-mode-rs doctor --fix`",
            path.display()
        ),
    )
}

pub fn gone(path: &Path) -> Error {
    Error::new(
        Code::DbGone,
        format!(
            "the store {} was removed while this process had it open. Restart the agent session to create a new one",
            path.display()
        ),
    )
}

/// What tells a file from another one at the same path.
#[cfg(unix)]
pub type Identity = (u64, u64);
#[cfg(not(unix))]
pub type Identity = ();

pub fn identity(path: &Path) -> io::Result<Identity> {
    let meta = fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        drop(meta);
        Ok(())
    }
}

/// Create `dir` and its parents. Directories that this call creates are 0700 (SQ-1).
pub fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

pub fn private_file(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// The lock that every user of a store holds shared, and that cleanup takes exclusively (SQ-7). It lies outside the
/// store directory, so it stays valid when that directory is deleted.
pub fn lock_file(home: &Path, key: &str) -> io::Result<File> {
    let dir = home.join("locks");
    let path = dir.join(format!("{key}.lock"));
    let open = || private_file(OpenOptions::new().write(true).create(true).truncate(false)).open(&path);
    match open() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            private_dir(&dir)?;
            open()
        }
        other => other,
    }
}

pub fn lock_shared(project: &Project) -> io::Result<File> {
    let file = lock_file(&project.home, &project.key)?;
    while file
        .lock_shared()
        .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
    {}
    // Some file systems have no such locks. Cleanup cannot get one there either, and then it deletes nothing.
    Ok(file)
}

/// Open, create or migrate the store file at `path`.
pub fn open(path: &Path) -> Sql<Connection> {
    if !path.exists() {
        create_file(path)?;
    }
    let mut conn = connect(path)?;
    if schema::version(&conn)? == 0 {
        use_wal(&conn)?;
    }
    schema::migrate(&mut conn)?;
    Ok(conn)
}

/// SQLite gives its side files the mode of the main file, so only this one needs care.
fn create_file(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    match private_file(OpenOptions::new().write(true).create_new(true)).open(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other.map(drop),
    }
}

fn connect(path: &Path) -> Sql<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(path, flags)?;
    wait_for_others(&mut conn)?;
    // Without this, every hook process would copy the log into the database and wait for the disk when it ends.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.set_prepared_statement_cache_capacity(64);
    conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA wal_autocheckpoint = 0;")?;
    Ok(conn)
}

/// The log is moved into the database when it has this size.
///
/// The first process to open a store reads the whole log, which takes about 0.7 ms for 2 MiB. Moving that much takes
/// 5 ms and waits for the disk, but only about one small event in fifty does it.
const LOG_MAX: u64 = 2 * 1_048_576;
/// Size from which a hook moves the log even when a server could do it.
const LOG_LIMIT: u64 = 8 * LOG_MAX;

/// Who trims the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trim {
    /// After a write. While a server has the store open, nobody reads the log again from the start, so the work is
    /// left to the server and a hook stays fast.
    AfterWrite,
    /// When a server is idle.
    Idle,
    /// When a server ends. The database is then complete without its log.
    Close,
}

/// Keep the log small. Best effort: when others use the log now, one of them does it later.
///
/// This replaces SQLite's automatic checkpoint. That one leaves the file as it is, and a process that opens the store
/// alone cannot see that the log was moved already. With hooks only, the log would grow for ever.
pub fn trim_log(conn: &mut Connection, path: &Path, when: Trim) {
    let size = fs::metadata(sibling(path, "-wal")).map_or(0, |m| m.len());
    if when != Trim::Close && size < LOG_MAX
        || (when == Trim::AfterWrite && size < LOG_LIMIT && has_server(path))
    {
        return;
    }
    let _ = conn.busy_timeout(Duration::ZERO);
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    let _ = wait_for_others(conn);
}

fn has_server(path: &Path) -> bool {
    let owners = path.with_file_name(OWNERS);
    fs::read_dir(owners).is_ok_and(|mut dir| dir.next().is_some())
}

/// SQLite does not always wait for the busy timeout when several processes switch a new file to WAL at once.
fn use_wal(conn: &Connection) -> Sql<()> {
    let start = Instant::now();
    loop {
        match conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())) {
            Err(e) if is_busy(&e) && start.elapsed() < BUSY_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => return Ok(other?),
        }
    }
}

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// `context.db` → `context.db<suffix>`.
pub fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// What `PRAGMA integrity_check` finds, if anything.
pub fn integrity(conn: &Connection) -> Sql<Option<String>> {
    let found: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    Ok((found != "ok").then_some(found))
}

/// The same for a store that may not open. Does not create or migrate anything.
pub fn problem(path: &Path) -> Sql<Option<String>> {
    integrity(&connect(path)?)
}
