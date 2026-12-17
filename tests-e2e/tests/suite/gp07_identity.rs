//! GP7: which project, worktree and session a row belongs to.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::json;
use tests_e2e::bridge::Bridge;
use tests_e2e::world::{files_below, write};
use tests_e2e::{Event, Mcp, Session, Source, World, agents, cli, proc};

const AGENT: &str = "claude-code";

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

// SQ-1
#[test]
fn the_store_is_private_to_the_user() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "s");
    session.say("hello");
    session.server().index("a", "b");
    let store = world.only_store();
    let key = store.file_name().unwrap().to_str().unwrap();
    assert_eq!(key.len(), 24, "{key}");
    assert!(key.bytes().all(|b| b.is_ascii_hexdigit()), "{key}");
    for file in files_below(&world.data) {
        assert_eq!(mode(&file) & 0o177, 0, "{} is {:o}", file.display(), mode(&file));
        for dir in file
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(&world.data))
        {
            assert_eq!(mode(dir), 0o700, "{}", dir.display());
        }
    }
}

// SQ-1
#[test]
fn the_default_home_is_in_the_users_home() {
    let mut world = World::new();
    world.unset_env("CONTEXT_MODE_RS_HOME");
    Mcp::start(&world, AGENT).index("a", "b");
    assert!(world.home.join(".context-mode-rs/projects").is_dir());
    assert!(!world.data.exists());
}

// SQ-2
#[test]
fn worktrees_share_a_store_and_other_repositories_do_not() {
    let world = World::new();
    let tree = world.worktree("side");
    std::fs::create_dir_all(world.project.join("deep/down")).unwrap();
    Mcp::start(&world, AGENT).index("main note", "a pelican in main");
    Mcp::start_in(&world, AGENT, &tree).index("side note", "a pelican in side");
    let mut deep = Mcp::start_in(&world, AGENT, &world.project.join("deep/down"));
    world.only_store();
    let project = json!({"queries": ["pelican"], "scope": "project"});
    deep.call("ctx_search", project.clone())
        .ok()
        .has("in main")
        .has("in side");
    deep.search("pelican").has("in main").lacks("in side");

    let other = world.outside("work/other");
    world.init_repo(&other);
    let mut server = Mcp::start_in(&world, AGENT, &other);
    server
        .call("ctx_search", project)
        .ok()
        .lacks("in main")
        .lacks("in side");
    server.index("x", "y");
    assert_eq!(world.stores().len(), 2);
}

// SQ-2
#[test]
fn a_link_to_the_project_is_the_project() {
    let world = World::new();
    let link = world.outside("shortcut");
    std::os::unix::fs::symlink(&world.project, &link).unwrap();
    Mcp::start(&world, AGENT).index("a", "a walrus");
    let mut server = Mcp::start_in(&world, AGENT, &link);
    server.search("walrus").has("a walrus");
    world.only_store();
}

// SQ-2
#[test]
fn without_git_the_directory_is_the_project() {
    let world = World::without_git();
    let other = world.outside("work/other");
    std::fs::create_dir_all(&other).unwrap();
    Mcp::start(&world, AGENT).index("a", "a walrus");
    Mcp::start(&world, AGENT).search("walrus").has("a walrus");
    Mcp::start_in(&world, AGENT, &other)
        .search("walrus")
        .lacks("a walrus");
}

// SQ-2, HK-10: hooks and the server meet in one store
#[test]
fn hooks_and_servers_of_every_agent_use_the_same_store() {
    let world = World::new();
    for host in agents::ALL {
        let mut session = Session::of(&world, host, &format!("by-{}", host.id()));
        session.say(&format!("a request from {} about herons", host.id()));
    }
    world.only_store();
    let mut server = Mcp::start(&world, AGENT);
    let args = json!({"queries": ["request herons"], "source": "prompt", "scope": "project"});
    let mut text = server.call("ctx_search", args.clone()).ok().text();
    for offset in [5, 10] {
        let mut args = args.clone();
        args["offset"] = json!(offset);
        text += &server.call("ctx_search", args).ok().text();
    }
    for host in agents::ALL {
        assert!(
            text.contains(&format!("from {} about", host.id())),
            "{}: {text}",
            host.id()
        );
    }
}

// SQ-3: the project comes from the event, and not from where the hook process runs
#[test]
fn a_hook_uses_the_directory_of_the_event() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "s");
    let event = Event::prompt("a request about otters");
    let native = session.native(&event).unwrap();
    let mut command = world.command(&cli::hook(AGENT));
    command.current_dir(world.outside("tmp"));
    command.env("CLAUDE_PROJECT_DIR", &world.project);
    proc::run(command, native.json.to_string().as_bytes()).ok();
    let args = json!({"queries": ["otters"], "source": "prompt"});
    Mcp::start(&world, AGENT)
        .call("ctx_search", args)
        .ok()
        .has("about otters");
}

// EX-2, IX-1, SQ-2
#[test]
fn a_linked_worktree_is_inside_the_project() {
    let world = World::new();
    let tree = world.worktree("side");
    let file = write(&tree.join("only-here.txt"), "a marmot in the side tree");
    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_index", json!({"path": file})).ok();
    let args = json!({"language": "shell", "code": "cat \"$CTX_FILE\"", "file": file});
    server
        .call("ctx_execute", args)
        .ok()
        .has("a marmot in the side tree");
}

// IX-1, EX-2
#[test]
fn containment_compares_path_components() {
    let world = World::new();
    world.file("..notes/a.txt", "an ibex note");
    world.file("real.txt", "an ibex file");
    std::os::unix::fs::symlink("real.txt", world.project.join("..alias")).unwrap();
    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_index", json!({"path": "..notes/a.txt"})).ok();
    server.call("ctx_index", json!({"path": "..alias"})).ok();
    server.call("ctx_index", json!({"path": "sub/../real.txt"}));
    server
        .call("ctx_index", json!({"path": ".."}))
        .error_code("OUTSIDE_PROJECT");
}

// SQ-2, AG-4: one bridge, two sessions in two projects
#[test]
fn a_bridge_keeps_sessions_and_projects_apart() {
    let world = World::new();
    let other = world.outside("work/other");
    world.init_repo(&other);
    let (mut bridge, _) = Bridge::start(&world, "pi");
    let index = |label: &str, text: &str| json!({"content": text, "source": label});
    bridge
        .call("ctx_index", &world.project, "one", &index("a", "the lynx of app"))
        .ok();
    bridge
        .call("ctx_index", &other, "two", &index("b", "the lynx of other"))
        .ok();
    let query = json!({"queries": ["lynx"], "scope": "project"});
    bridge
        .call("ctx_search", &world.project, "one", &query)
        .ok()
        .has("of app")
        .lacks("of other");
    bridge
        .call("ctx_search", &other, "two", &query)
        .ok()
        .has("of other")
        .lacks("of app");
    let pwd = json!({"language": "shell", "code": "pwd -P"});
    bridge
        .call("ctx_execute", &other, "two", &pwd)
        .ok()
        .has(other.to_str().unwrap());
}

// CS-6, SQ-2: the same session id in two projects
#[test]
fn a_session_id_is_not_shared_between_projects() {
    let world = World::new();
    let other = world.outside("work/other");
    world.init_repo(&other);
    Session::new(&world, AGENT, "same").say("a request about yaks");
    let mut second = Session::new(&world, AGENT, "same").at(&other);
    second.fire(&Event::Start(Source::Startup));
    second.say("something else");
    let state = second.resume();
    assert!(!state.contains("yaks"), "{state}");
}
