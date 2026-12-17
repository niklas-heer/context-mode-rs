//! SQ-1 to SQ-7, ST-2 and LC-5: what happens to the files.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used
)]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cm_core::AgentId;
use cm_core::consts::{RETENTION_DAYS, SYNC_INDEX_MAX};
use cm_core::context::now_ms;
use cm_core::project::Project;
use cm_core::store::{EventKind, Filter, Purge, Stores, WriteBatch};
use cm_store::{Owner, clean_up, set_aside_corrupt};
use common::{Home, ctx, event, events, fresh, labels, put, search, text, usage};

const DAY_MS: i64 = 86_400_000;

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Every file and directory below `dir` with its bytes and modification time.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_owned()];
    while let Some(path) = todo.pop() {
        let meta = fs::metadata(&path).unwrap();
        let bytes = if meta.is_dir() {
            todo.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            Vec::new()
        } else {
            fs::read(&path).unwrap()
        };
        out.insert(path, (bytes, meta.modified().unwrap()));
    }
    out
}

fn with_usage() -> WriteBatch {
    WriteBatch {
        usage: vec![usage("Bash", 100, 10)],
        ..events(vec![event(EventKind::Prompt, "", "hello")])
    }
}

#[test]
fn sq1_files_are_private_and_below_the_project_key() {
    let home = Home::new();
    let store = home.store();
    put(store.as_ref(), &home.ctx("s"), text("a", "b"));
    let root = home.path().join("home");
    let dir = root.join("projects/key-one");
    for d in [&root, &root.join("projects"), &dir] {
        assert_eq!(mode(d), 0o700, "{}", d.display());
    }
    for name in ["context.db", "context.db-wal", "context.db-shm"] {
        assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
    }
}

#[test]
fn one_open_store_per_project_and_a_closed_one_opens_again() {
    let home = Home::new();
    let (a, b) = (home.store(), home.store());
    assert!(std::ptr::addr_eq(a.as_ref(), b.as_ref()));
    put(a.as_ref(), &home.ctx("s"), text("a", &"words ".repeat(800_000)));
    a.close();
    a.close();
    assert!(a.health(false).is_err());
    let wal = home.project("one").store_dir().join("context.db-wal");
    assert_eq!(
        fs::metadata(wal).map_or(0, |m| m.len()),
        0,
        "a large log is moved into the database"
    );
    assert_eq!(home.store().health(false).unwrap().sources, 1);
}

#[test]
fn sq5_a_newer_schema_is_refused_and_left_alone() {
    let home = Home::new();
    home.store().close();
    let path = home.project("one").db_path();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    let before = fs::read(&path).unwrap();
    let e = fresh().open(&home.project("one")).err().unwrap();
    assert!(
        e.to_string().starts_with("DB_NEWER: the store has schema 99"),
        "{e}"
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(set_aside_corrupt(&home.project("one")).unwrap(), None);
}

#[test]
fn sq5_a_deleted_or_replaced_store_is_reported_as_gone() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let id = put(store.as_ref(), &ctx, text("a", "b")).id;
    let dir = home.project("one").store_dir();
    fs::remove_dir_all(&dir).unwrap();
    let gone = |e: cm_core::Error| assert!(e.to_string().starts_with("DB_GONE: "), "{e}");
    gone(store.commit(&ctx, with_usage()).unwrap_err());
    gone(store.read(&ctx, id, 0, 5).unwrap_err());
    gone(store.search(&ctx, "b", &Filter::default(), 0, 5).unwrap_err());
    gone(home.stores.open(&home.project("one")).err().unwrap());
    // A hook creates a new file at the same path. The old connection must not write into nowhere.
    put(home.reopened().as_ref(), &ctx, text("new", "words"));
    gone(store.commit(&ctx, with_usage()).unwrap_err());
    // After closing, the process can use the new one.
    store.close();
    assert_eq!(labels(&search(home.store().as_ref(), &ctx, "words")), ["new"]);
}

#[test]
fn sq6_a_corrupt_store_is_reported_and_set_aside() {
    let home = Home::new();
    let project = home.project("one");
    assert_eq!(set_aside_corrupt(&project).unwrap(), None, "no store yet");
    home.store().close();
    assert_eq!(set_aside_corrupt(&project).unwrap(), None, "a good store stays");
    let path = project.db_path();
    let _ = fs::remove_file(project.store_dir().join("context.db-wal"));
    fs::write(
        &path,
        b"this is not a database, but it is long enough to look like one".repeat(100),
    )
    .unwrap();
    let e = fresh().open(&project).err().unwrap();
    assert!(e.to_string().starts_with("DB_CORRUPT: "), "{e}");
    assert!(e.message().contains("doctor --fix"));
    let aside = set_aside_corrupt(&project).unwrap().unwrap();
    assert!(fs::read(&aside).unwrap().starts_with(b"this is not"));
    let store = fresh().open(&project).unwrap();
    assert_eq!(store.health(true).unwrap().sources, 0);
    assert_eq!(set_aside_corrupt(&project).unwrap(), None);
}

#[test]
fn sq6_damage_in_the_middle_is_found() {
    let home = Home::new();
    let project = home.project("one");
    let store = home.store();
    for i in 0..200 {
        put(
            store.as_ref(),
            &home.ctx("s"),
            text(&format!("{i}"), &format!("{i} text ").repeat(800)),
        );
    }
    store.close();
    let path = project.db_path();
    let mut bytes = fs::read(&path).unwrap();
    let middle = bytes.len() / 8;
    bytes[middle..middle * 5].fill(0xA5);
    fs::write(&path, bytes).unwrap();
    let store = fresh().open(&project).unwrap();
    assert!(store.health(true).map_or(true, |h| h.integrity_problem.is_some()));
    assert!(set_aside_corrupt(&project).unwrap().is_some());
    let e = store.health(false).unwrap_err();
    assert_eq!(e.code.as_str(), "DB_GONE");
}

#[test]
fn st2_usage_of_other_projects_leaves_their_files_unchanged() {
    let home = Home::new();
    // One with everything in its log, as hooks leave it, one that was moved into the database, and one in use.
    let log = home.project("log");
    fresh()
        .open(&log)
        .unwrap()
        .commit(&ctx(&log, "a", 0), with_usage())
        .unwrap();
    let moved = home.project("mo ved?#%");
    let store = fresh().open(&moved).unwrap();
    store.commit(&ctx(&moved, "b", 0), with_usage()).unwrap();
    store.purge(&ctx(&moved, "nobody", 0), Purge::Session).unwrap();
    drop(store);
    let wal = |p: &Project| fs::metadata(p.store_dir().join("context.db-wal")).map_or(0, |m| m.len());
    assert!(wal(&log) > 0 && wal(&moved) == 0);
    let used = home.project("used");
    let server = fresh().open(&used).unwrap();
    server.commit(&ctx(&used, "c", 0), with_usage()).unwrap();
    fs::create_dir(home.path().join("home/projects/empty")).unwrap();
    let broken = home.path().join("home/projects/broken");
    fs::create_dir(&broken).unwrap();
    fs::write(broken.join("context.db"), "garbage").unwrap();

    let store = home.store();
    let mine = home.ctx("a");
    store.commit(&mine, with_usage()).unwrap();
    let dirs = [log.store_dir(), moved.store_dir(), broken];
    let before: Vec<_> = dirs.iter().map(|d| snapshot(d)).collect();
    let used_before = snapshot(&used.store_dir());
    std::thread::sleep(Duration::from_millis(20));
    let report = store.usage(&mine).unwrap();
    assert_eq!(report.project[0].calls, 1);
    assert_eq!(
        (report.all_projects[0].calls, report.all_projects[0].produced),
        (4, 400)
    );
    for (dir, before) in dirs.iter().zip(before) {
        assert!(snapshot(dir) == before, "{} changed", dir.display());
    }
    // The lock bytes of a store in use live in its `-shm` file, which holds no data.
    let data = |s: BTreeMap<PathBuf, _>| -> Vec<_> {
        s.into_iter()
            .filter(|(p, _)| !p.to_string_lossy().ends_with("-shm"))
            .collect()
    };
    assert_eq!(data(snapshot(&used.store_dir())), data(used_before));
    server.commit(&ctx(&used, "c", 0), with_usage()).unwrap();
    assert_eq!(store.usage(&mine).unwrap().all_projects[0].calls, 5);
}

#[test]
fn sq7_cleanup_spares_new_and_used_stores() {
    let home = Home::new();
    let root = home.path().join("home");
    assert_eq!(clean_up(&root, now_ms()).unwrap(), [""; 0]);
    let names = ["old", "open", "owned"];
    for name in names {
        let p = home.project(name);
        fresh()
            .open(&p)
            .unwrap()
            .commit(&ctx(&p, "s", 0), with_usage())
            .unwrap();
    }
    let open = fresh().open(&home.project("open")).unwrap();
    let owner = Owner::register(&home.project("owned"), AgentId::Codex).unwrap();
    let retention = i64::from(RETENTION_DAYS) * DAY_MS;
    assert_eq!(clean_up(&root, now_ms() + retention - DAY_MS).unwrap(), [""; 0]);
    let later = now_ms() + retention + DAY_MS;
    assert_eq!(clean_up(&root, later).unwrap(), ["key-old"]);
    assert!(!home.project("old").store_dir().exists());
    assert_eq!(clean_up(&root, later).unwrap(), [""; 0]);
    open.commit(&ctx(&home.project("open"), "s", 0), with_usage())
        .unwrap();
    drop((open, owner));
    assert_eq!(clean_up(&root, later).unwrap(), ["key-open", "key-owned"]);
    // A deleted store can come back.
    assert_eq!(
        fresh()
            .open(&home.project("old"))
            .unwrap()
            .health(true)
            .unwrap()
            .sources,
        0
    );
}

#[test]
fn sq7_cleanup_respects_owner_files_and_keeps_stores_that_were_set_aside() {
    let home = Home::new();
    let root = home.path().join("home");
    let project = home.project("one");
    home.reopened().close();
    let owners = project.store_dir().join("owners");
    let owner = Owner::register(&project, AgentId::Codex).unwrap();
    let file = fs::read_dir(&owners).unwrap().next().unwrap().unwrap().path();
    let entry = fs::read(&file).unwrap();
    drop(owner);
    // The mark of a process that still runs, without its lock.
    fs::write(&file, &entry).unwrap();
    let later = now_ms() + i64::from(RETENTION_DAYS + 1) * DAY_MS;
    assert_eq!(clean_up(&root, later).unwrap(), [""; 0]);
    // The same pid with another start time is another process.
    let mut other: serde_json::Value = serde_json::from_slice(&entry).unwrap();
    other["start"] = 1.into();
    fs::write(&file, other.to_string()).unwrap();
    let aside = project.store_dir().join("context.db.corrupt-1");
    fs::write(&aside, "keep me").unwrap();
    assert_eq!(clean_up(&root, later).unwrap(), ["key-one"]);
    assert!(aside.exists() && !project.db_path().exists());
}

#[test]
fn lc5_the_owner_file_names_the_process_and_goes_away() {
    let home = Home::new();
    let project = home.project("one");
    let owners = project.store_dir().join("owners");
    let list = || {
        fs::read_dir(&owners)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>()
    };
    let owner = Owner::register(&project, AgentId::Gemini).unwrap();
    let second = Owner::register(&project, AgentId::Gemini).unwrap();
    assert_eq!(list().len(), 2);
    let entry: serde_json::Value = serde_json::from_slice(&fs::read(&list()[0]).unwrap()).unwrap();
    assert_eq!(entry["pid"], std::process::id());
    assert!(entry["start"].as_u64().unwrap() > 0);
    assert_eq!(entry["agent"], "gemini");
    assert_eq!(mode(&list()[0]), 0o600);
    drop((owner, second));
    assert_eq!(list(), [""; 0].map(PathBuf::from));
    // Marks of killed processes are removed by the next server.
    fs::write(
        owners.join("999999999-0.json"),
        r#"{"pid": 999999999, "start": 5}"#,
    )
    .unwrap();
    let _owner = Owner::register(&project, AgentId::Gemini).unwrap();
    assert_eq!(list().len(), 1);
}

#[test]
fn sq7_a_wrong_clock_does_not_delete_a_store() {
    // A time before 1970 says nothing about the last use.
    let home = Home::new();
    home.reopened().close();
    let db = home.project("one").db_path();
    fs::File::options()
        .write(true)
        .open(db)
        .unwrap()
        .set_modified(UNIX_EPOCH - Duration::from_secs(5))
        .unwrap();
    assert_eq!(clean_up(&home.path().join("home"), now_ms()).unwrap(), [""; 0]);
}

#[test]
fn the_log_stays_small_with_hooks_only_and_is_left_to_a_server() {
    let home = Home::new();
    let project = home.project("one");
    let ctx = home.ctx("s");
    let wal = project.store_dir().join("context.db-wal");
    let mut corpus = common::Corpus::new(8, 500);
    let mut hooks = |n: usize| {
        let sizes = (0..n).map(|_| {
            put(
                home.reopened().as_ref(),
                &ctx,
                text("out", &corpus.text(SYNC_INDEX_MAX * 4)),
            );
            fs::metadata(&wal).map_or(0, |m| m.len())
        });
        sizes.max().unwrap()
    };
    let mib = 1 << 20;
    assert!(hooks(40) < 3 * mib);
    let owner = Owner::register(&project, AgentId::Codex).unwrap();
    assert!(hooks(20) > 4 * mib);
    home.store().index_pending(0).unwrap();
    assert_eq!(fs::metadata(&wal).unwrap().len(), 0);
    // Even when the server never gets to it, there is a limit.
    assert!(hooks(100) < 18 * mib);
    drop(owner);
}
