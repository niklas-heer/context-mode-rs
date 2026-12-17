//! Byte counts of calls, also from the stores of other projects (ST-1, ST-2).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::path::Path;
use std::time::SystemTime;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};

use cm_core::RequestCtx;
use cm_core::store::{UsageReport, UsageRow};

use crate::blob::to_u64;
use crate::db::{BUSY_TIMEOUT, Sql, sibling};

pub fn report(conn: &Connection, ctx: &RequestCtx) -> Sql<UsageReport> {
    let session = rows(conn, Some(ctx.session.as_str()))?;
    let project = rows(conn, None)?;
    let mut all = Sums::default();
    all.add(&project);
    for dir in fs::read_dir(ctx.project.home.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if dir.file_name().to_str() == Some(&ctx.project.key) {
            continue;
        }
        // A store that cannot be read has nothing to add. Its own doctor reports it.
        if let Some(rows) = other(&ctx.project.home, &dir.path()) {
            all.add(&rows);
        }
    }
    Ok(UsageReport {
        session,
        project,
        all_projects: all.0.into_values().collect(),
    })
}

#[derive(Default)]
struct Sums(BTreeMap<(String, String), UsageRow>);

impl Sums {
    fn add(&mut self, rows: &[UsageRow]) {
        for row in rows {
            let sum = self
                .0
                .entry((row.agent.clone(), row.tool.clone()))
                .or_insert_with(|| UsageRow {
                    agent: row.agent.clone(),
                    tool: row.tool.clone(),
                    ..UsageRow::default()
                });
            sum.calls += row.calls;
            sum.produced += row.produced;
            sum.returned += row.returned;
        }
    }
}

fn rows(conn: &Connection, session: Option<&str>) -> Sql<Vec<UsageRow>> {
    let mut statement = conn.prepare(
        "SELECT agent, tool, count(*), sum(produced), sum(returned) FROM usage
         WHERE ?1 IS NULL OR session = ?1 GROUP BY agent, tool ORDER BY agent, tool",
    )?;
    let rows = statement.query_map([session], |r| {
        Ok(UsageRow {
            agent: r.get(0)?,
            tool: r.get(1)?,
            calls: to_u64(r.get(2)?),
            produced: to_u64(r.get(3)?),
            returned: to_u64(r.get(4)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Read another project's store and leave its directory as it is, byte for byte.
///
/// A normal read-only connection to a WAL database creates or rebuilds the `-shm` file. So there are three cases:
///
/// - The log is empty: everything is in the main file, which is opened as `immutable`. No lock and no side file is
///   touched. If a writer came in the meantime, the read is repeated.
/// - The log has data and nobody has the store open, which the project lock proves: exclusive locking mode keeps the
///   log index in memory. The connection only reads, and it does not move the log into the database when it closes.
/// - The log has data and a process has the store open: an ordinary read-only connection uses the side files that
///   process already made.
fn other(home: &Path, dir: &Path) -> Option<Vec<UsageRow>> {
    let path = dir.join("context.db");
    let key = dir.file_name()?.to_str()?;
    for _ in 0..3 {
        let before = state(&path)?;
        let (conn, _lock) = if before.log == 0 {
            (open_immutable(&path)?, None)
        } else {
            let lock = File::open(home.join("locks").join(format!("{key}.lock"))).ok();
            match lock.filter(|l| l.try_lock().is_ok()) {
                Some(lock) => (open_private(&path)?, Some(lock)),
                None => (
                    Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?,
                    None,
                ),
            }
        };
        conn.busy_timeout(BUSY_TIMEOUT).ok()?;
        let found = rows(&conn, None);
        if before.log > 0 || state(&path)? == before {
            return found.ok();
        }
    }
    None
}

#[derive(PartialEq, Eq)]
struct State {
    log: u64,
    bytes: u64,
    modified: Option<SystemTime>,
}

fn state(path: &Path) -> Option<State> {
    let meta = fs::metadata(path).ok()?;
    Some(State {
        log: fs::metadata(sibling(path, "-wal")).map_or(0, |m| m.len()),
        bytes: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn open_immutable(path: &Path) -> Option<Connection> {
    let mut uri = String::from("file:");
    for b in path.to_str()?.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(char::from(b));
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri.push_str("?immutable=1");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    Connection::open_with_flags(uri, flags).ok()
}

fn open_private(path: &Path) -> Option<Connection> {
    // SQLite needs a writable handle for the exclusive lock.
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).ok()?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .ok()?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA locking_mode = EXCLUSIVE;")
        .ok()?;
    Some(conn)
}
