//! GP8: several servers and hooks on one store, crashes, and cleanup.

use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::json;
use tests_e2e::doctor::{self, Status};
use tests_e2e::world::{files_below, write};
use tests_e2e::{Event, Mcp, Session, Tool, World, cli, text};

const AGENT: &str = "claude-code";

// SQ-4
#[test]
fn four_servers_and_hooks_write_to_one_store() {
    const ROUNDS: usize = 12;
    let world = World::new();
    thread::scope(|s| {
        for server in 0..4 {
            let world = &world;
            s.spawn(move || {
                let mut mcp = Mcp::start(world, AGENT);
                for round in 0..ROUNDS {
                    mcp.index(
                        &format!("s{server}-{round}"),
                        &format!("badger {server} {round}\n{}", text::log(20_000)),
                    );
                    mcp.shell(&format!("echo stoat {server} {round}")).ok();
                    mcp.search("badger").lacks("busy").lacks("locked");
                }
                assert_eq!(
                    mcp.wire.stderr().matches("locked").count(),
                    0,
                    "{}",
                    mcp.wire.stderr()
                );
            });
        }
        for hook in 0..4 {
            let world = &world;
            s.spawn(move || {
                let mut session = Session::new(world, AGENT, &format!("h{hook}"));
                for round in 0..ROUNDS {
                    session.say(&format!("weasel {hook} {round}"));
                    let effect =
                        session.after(Tool::shell(format!("make {hook} {round}")), text::log(80_000));
                    effect.replaced();
                }
            });
        }
    });
    let mut server = Mcp::start(&world, AGENT);
    for i in 0..4 {
        for round in 0..ROUNDS {
            let args = json!({"queries": [""], "source": format!("s{i}-{round}")});
            server
                .call("ctx_search", args)
                .ok()
                .has(&format!("badger {i} {round}\n"));
        }
    }
    for hook in 0..4 {
        let args = json!({"queries": [], "source": "prompt", "sort": "timeline", "scope": "project"});
        let text = server.call("ctx_search", args).ok().text();
        assert!(text.contains(&format!("weasel {hook} 0")), "{text}");
    }
    doctor::assert_intact(&world);
}

// SQ-5: the first writers race to create the store
#[test]
fn many_first_writers_create_one_store() {
    let world = World::new();
    thread::scope(|s| {
        for i in 0..12 {
            let world = &world;
            s.spawn(move || {
                let mut session = Session::new(world, AGENT, &format!("s{i}"));
                session.say(&format!("first words of visitor-{i:02}"));
            });
        }
    });
    world.only_store();
    let mut server = Mcp::start(&world, AGENT);
    let mut found = String::new();
    for offset in [0, 5, 10] {
        let args = json!({"queries": ["first words visitor"], "source": "prompt", "scope": "project", "offset": offset});
        found += &server.call("ctx_search", args).ok().text();
    }
    for i in 0..12 {
        assert!(
            found.contains(&format!("visitor-{i:02}")),
            "visitor-{i:02} is lost: {found}"
        );
    }
    doctor::assert_intact(&world);
}

// SQ-4, HK-1b: a killed writer leaves whole records only
#[test]
fn a_killed_server_loses_nothing_that_was_answered() {
    let world = World::new();
    let mut answered = Vec::new();
    for round in 0..5_u64 {
        let mut server = Mcp::start(&world, AGENT);
        for i in 0..3 {
            let label = format!("kept-{round}-{i}");
            server.index(&label, &format!("{label}\n{}", text::log(30_000)));
            answered.push(label);
        }
        server.begin(
            "ctx_index",
            json!({"content": text::log(3_000_000), "source": "interrupted"}),
        );
        thread::sleep(Duration::from_millis(7 * round));
        server.wire.kill();
    }
    let mut server = Mcp::start(&world, AGENT);
    for label in &answered {
        let args = json!({"queries": [""], "source": label});
        server
            .call("ctx_search", args)
            .ok()
            .has(&format!("{label}\nstep 000000"));
    }
    doctor::assert_intact(&world);
}

// SQ-4: a hook that dies in the middle
#[test]
fn killed_hooks_leave_the_store_intact() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "s");
    session.say("before");
    let event = Event::post(Tool::shell("make"), text::log(2_000_000));
    let payload = session.native(&event).unwrap().json.to_string();
    for delay in [1, 3, 6, 10, 15, 25] {
        let mut child = world
            .command(&cli::hook(AGENT))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let bytes = payload.clone();
        let writer = thread::spawn(move || std::io::Write::write_all(&mut input, bytes.as_bytes()));
        thread::sleep(Duration::from_millis(delay));
        drop(child.kill());
        drop(child.wait());
        drop(writer.join());
    }
    session.say("after");
    assert!(session.resume().contains("after"));
    doctor::assert_intact(&world);
}

// SQ-5
#[test]
fn a_store_that_vanished_is_named() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("a", "b");
    let store = world.only_store();
    for file in files_below(&store) {
        if file
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("context.db")
        {
            std::fs::remove_file(file).unwrap();
        }
    }
    server
        .call("ctx_search", json!({"queries": ["b"]}))
        .error_code("DB_GONE");
    server
        .call("ctx_index", json!({"content": "c", "source": "c"}))
        .error_code("DB_GONE");
    assert!(
        !store.join("context.db").exists(),
        "a new empty store would hide the loss"
    );
}

// SQ-6, MC-9
#[test]
fn a_corrupt_store_is_kept_aside_by_the_fix() {
    let world = World::new();
    Mcp::start(&world, AGENT).index("a", "b");
    let store = world.only_store();
    for file in files_below(&store) {
        let name = file.file_name().unwrap().to_str().unwrap().to_owned();
        if name == "context.db" {
            std::fs::write(&file, b"these bytes are no database. ".repeat(500)).unwrap();
        } else if name.starts_with("context.db-") {
            std::fs::remove_file(&file).unwrap();
        }
    }
    let mut server = Mcp::start(&world, AGENT);
    server
        .call("ctx_search", json!({"queries": ["b"]}))
        .error_code("DB_CORRUPT");
    assert!(doctor::report(&mut server).count(Status::Fail) >= 1);
    server.finish();
    Session::new(&world, AGENT, "s")
        .before(Tool::shell("ls"))
        .nothing();

    world.run(&cli::doctor_fix(AGENT));
    let kept = files_below(&store).iter().any(|f| {
        f.file_name().unwrap() != "context.db"
            && std::fs::read(f)
                .unwrap()
                .starts_with(b"these bytes are no database")
    });
    assert!(kept, "the old file is gone: {:?}", files_below(&store));
    Mcp::start(&world, AGENT).index("fresh", "start");
    doctor::assert_intact(&world);
}

/// Sets the access and change times of everything in `store` to `days` ago.
fn age(store: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 86_400);
    let times = std::fs::FileTimes::new().set_accessed(then).set_modified(then);
    let mut paths = files_below(store);
    paths.push(store.to_path_buf());
    for path in paths {
        std::fs::File::open(path).unwrap().set_times(times).unwrap();
    }
}

// SQ-7
#[test]
fn cleanup_removes_only_old_stores_without_an_owner() {
    let world = World::new();
    let store_of = |name: &str| {
        let before = world.stores();
        let dir = world.outside("work").join(name);
        world.init_repo(&dir);
        let mut server = Mcp::start_in(&world, AGENT, &dir);
        server.index("a", name);
        let store = world.stores().into_iter().find(|s| !before.contains(s)).unwrap();
        (server, store)
    };
    let (old, old_store) = store_of("old");
    let (recent, recent_store) = store_of("recent");
    let (mut live, live_store) = store_of("live");
    let (dead, dead_store) = store_of("dead");
    old.finish();
    recent.finish();
    dead.finish();
    // An owner file that a crash left behind: its process id belongs to nobody.
    write(
        &dead_store.join("owners/crashed.json"),
        json!({"pid": 4_194_303, "start_time": 1, "started": 1}).to_string(),
    );
    age(&old_store, 15);
    age(&recent_store, 13);
    age(&live_store, 15);
    age(&dead_store, 15);

    // Any later start may clean up.
    let mut server = Mcp::start(&world, AGENT);
    server.index("x", "y");
    server.finish();
    let gone = tests_e2e::proc::until(Duration::from_secs(3), || !old_store.exists());
    if gone {
        assert!(!dead_store.exists(), "a dead owner keeps a store alive");
    } else {
        eprintln!("SKIP: a server start does not clean up, which the specification allows");
    }
    assert!(recent_store.join("context.db").exists(), "13 days are not enough");
    assert!(live_store.join("context.db").exists(), "its server is alive");
    live.search("live").has("live");
}
