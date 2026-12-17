//! GP4: runs, long and cancelled runs, and the life of the server process.

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tests_e2e::bridge::Bridge;
use tests_e2e::mcp::LEGACY;
use tests_e2e::proc::{self, PATIENCE, Sleeper, descendants, installed, is_alive, until};
use tests_e2e::world::files_below;
use tests_e2e::{Mcp, Reply, World, cli, need, text};

const AGENT: &str = "claude-code";
/// The specification gives 1 s. The second one is for a busy test machine.
const CANCEL: Duration = Duration::from_secs(2);

fn run(language: &str, code: &str) -> Value {
    json!({"language": language, "code": code})
}

/// The word in `reply` that names a stored text holding `needle`.
#[track_caller]
fn job_label(server: &mut Mcp, reply: &Reply, needle: &str) -> String {
    let text = reply.text();
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| "`\"'.,:;()[]".contains(c)))
        .filter(|w| !w.is_empty())
        .collect();
    let end = Instant::now() + PATIENCE;
    while Instant::now() < end {
        for word in &words {
            let reply = server.call("ctx_search", json!({"queries": [""], "source": word}));
            if !reply.is_error && reply.blocks.get(1).is_some_and(|b| b.contains(needle)) {
                return (*word).to_owned();
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("no word of this reply finds the output of the job: {text}");
}

// EX-1, EX-7b: UTF-8 in every runtime
#[test]
fn every_language_runs_or_names_what_is_missing() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let cases: [(&str, &[&str], &str); 10] = [
        ("shell", &["sh"], "echo \"$((6 * 7)) größe\""),
        ("python", &["python3"], "print(6 * 7, 'größe')"),
        (
            "javascript",
            &["node", "bun", "deno"],
            "console.log(6 * 7, 'größe')",
        ),
        (
            "typescript",
            &["bun", "deno", "tsx"],
            "const n: number = 6 * 7; console.log(n, 'größe')",
        ),
        ("ruby", &["ruby"], "puts \"#{6 * 7} größe\""),
        ("perl", &["perl"], "print 6 * 7, \" größe\\n\";"),
        ("lua", &["lua", "luajit"], "print(6 * 7, 'größe')"),
        ("php", &["php"], "<?php echo 6 * 7, ' größe';"),
        (
            "go",
            &["go"],
            "package main\nimport \"fmt\"\nfunc main() { fmt.Println(6*7, \"größe\") }",
        ),
        ("powershell", &["pwsh"], "Write-Output \"$(6 * 7) größe\""),
    ];
    for (language, programs, code) in cases {
        let reply = server.call("ctx_execute", run(language, code));
        if reply.is_error && !installed(programs) {
            let text = reply.error_code("NO_RUNTIME").to_lowercase();
            assert!(text.contains(language), "{text}");
            eprintln!("SKIP {language}: no runtime on this machine");
            continue;
        }
        let reply = reply.ok();
        assert_eq!(reply.head().exit, "0", "{language}: {}", reply.text());
        reply.has("42").has("größe");
    }
}

// EX-1, SQ-3
#[test]
fn a_run_starts_in_the_worktree_of_the_caller() {
    let world = World::new();
    let tree = world.worktree("side");
    let mut main = Mcp::start(&world, AGENT);
    let mut side = Mcp::start_in(&world, AGENT, &tree);
    main.shell("pwd -P")
        .ok()
        .has(&format!("{}\n", world.project.display()));
    let reply = side.shell("pwd -P; echo end").ok();
    reply.has(&format!("{}\n", tree.display()));
}

// EX-2
#[test]
fn a_file_is_passed_by_path() {
    let world = World::new();
    world.file("data/count.txt", "a\nb\nc\n");
    let mut server = Mcp::start(&world, AGENT);
    let code = "grep -c . \"$CTX_FILE\"; echo \"at $CTX_FILE\"";
    let reply = server
        .call(
            "ctx_execute",
            json!({"language": "shell", "code": code, "file": "data/count.txt"}),
        )
        .ok();
    reply.has("3\n").has("count.txt");
    let python = "import os; print(len(open(os.environ['CTX_FILE']).read()))";
    let path = world.project.join("data/count.txt");
    server
        .call(
            "ctx_execute",
            json!({"language": "python", "code": python, "file": path}),
        )
        .ok()
        .has("6");
    let missing = json!({"language": "shell", "code": "true", "file": "data/none.txt"});
    assert!(server.call("ctx_execute", missing).error().contains("none.txt"));
}

// EX-2b
#[test]
fn stored_output_can_be_processed_again() {
    let world = World::new();
    let stored = text::log_with(60_000, "total: 4711 parcels");
    let mut server = Mcp::start(&world, AGENT);
    let handle = server.index("shipping log", &stored).handle();
    let code = "wc -c; wc -c < \"$CTX_SOURCE\"; grep total \"$CTX_SOURCE\"; echo x >> \"$CTX_SOURCE\" || echo read-only";
    for source in [handle.as_str(), "shipping log"] {
        let reply = server
            .call(
                "ctx_execute",
                json!({"language": "shell", "code": code, "source": source}),
            )
            .ok();
        let text = reply.text();
        assert_eq!(text.matches(&stored.len().to_string()).count(), 2, "{text}");
        reply.has("total: 4711 parcels").has("read-only");
    }
    let unknown = json!({"language": "shell", "code": "cat", "source": "s999999"});
    server.call("ctx_execute", unknown).error_code("NOT_FOUND");
}

// EX-2b: the same project only
#[test]
fn a_source_of_another_project_is_not_found() {
    let world = World::new();
    let other = world.outside("work/other");
    world.init_repo(&other);
    Mcp::start_in(&world, AGENT, &other).index("foreign notes", "the blue door");
    let mut server = Mcp::start(&world, AGENT);
    let args = json!({"language": "shell", "code": "cat", "source": "foreign notes"});
    server.call("ctx_execute", args).error_code("NOT_FOUND");
}

// EX-3, SB-10
#[test]
fn the_first_line_gives_exit_size_and_tier() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let reply = server.shell("printf 'twelve bytes'; exit 3");
    let head = reply.head();
    assert_eq!((head.exit.as_str(), head.bytes), ("3", 12), "{}", reply.text());
    assert!(
        ["bwrap", "landlock"].contains(&head.tier.as_str()),
        "{}",
        head.tier
    );
    assert_eq!(server.shell("true").ok().head().bytes, 0);
}

// EX-3, SE-10: no lossy cut
#[test]
fn output_over_the_cap_is_stored_and_can_be_read_back() {
    let world = World::new();
    let log = text::log_with(90_000, "CRITICAL valve 7 stuck");
    world.file("build.log", &log);
    let mut server = Mcp::start(&world, AGENT);
    let code = "while IFS= read -r l; do printf '%s\\n' \"$l\"; done < build.log";
    let reply = server.shell(code).ok();
    assert_eq!(reply.head().bytes, log.len() as u64);
    assert!(reply.bytes() <= 16_384, "{} B", reply.bytes());
    reply.has("ctx_search");
    let source = reply.handle();
    assert_eq!(server.read(&source, log.len()), log);
    server.search("valve 7 stuck").has("CRITICAL valve 7 stuck");
}

// EX-3
#[test]
fn output_up_to_the_cap_comes_whole() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let log = text::log(15_000);
    world.file("small.log", &log);
    server
        .shell("while IFS= read -r l; do echo \"$l\"; done < small.log")
        .ok()
        .has(log.trim_end());
}

// EX-3
#[test]
fn an_intent_brings_the_matching_part() {
    let world = World::new();
    world.file(
        "build.log",
        text::log_with(12_000, "error: the turbine module lacks a license"),
    );
    let mut server = Mcp::start(&world, AGENT);
    let code = "while IFS= read -r l; do echo \"$l\"; done < build.log";
    let args = json!({"language": "shell", "code": code, "intent": "turbine license error"});
    let reply = server.call("ctx_execute", args).ok();
    reply.has("the turbine module lacks a license").has("ctx_search");
    assert!(
        reply.bytes() < 10_000,
        "only matching chunks come back, not {} B",
        reply.bytes()
    );
    // Small output stays whole, with an intent as well.
    let args = json!({"language": "shell", "code": "echo one; echo two", "intent": "one"});
    server.call("ctx_execute", args).ok().has("one\ntwo");
}

// EX-4, EX-13
#[test]
fn every_output_is_indexed_under_a_telling_label() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.shell("echo 'the quartz pump is on'").ok();
    server
        .search("quartz pump")
        .has("the quartz pump is on")
        .has("echo");
    let args = json!({"language": "shell", "code": "echo 'a topaz fan'", "summary": "ventilation survey"});
    server.call("ctx_execute", args).ok();
    server.search("topaz").has("ventilation survey");
}

// EX-5
#[test]
fn exit_one_is_an_error_only_with_a_message() {
    let world = World::new();
    world.file("a.txt", "x\n");
    let mut server = Mcp::start(&world, AGENT);
    let quiet = server.shell("grep zzz a.txt");
    assert!(!quiet.is_error, "{}", quiet.text());
    assert_eq!(quiet.head().exit, "1");
    let loud = server.shell("echo 'fatal: no such branch' >&2; exit 1");
    assert!(loud.is_error, "{}", loud.text());
    loud.has("no such branch");
}

// EX-6, EX-14
#[test]
fn a_timeout_ends_the_whole_tree_and_runs_nothing_again() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let sleeper = Sleeper::default();
    let sleep = sleeper.command();
    let code = format!("echo before; trap '' TERM; setsid {sleep} & {sleep} & {sleep}");
    let start = Instant::now();
    let args = json!({"language": "shell", "code": code, "timeoutMs": 1_500});
    let reply = server.call("ctx_execute", args);
    assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
    assert!(reply.is_error);
    reply.has("exit timeout");
    sleeper.assert_gone_within(CANCEL);
    assert!(
        !until(Duration::from_millis(600), || !sleeper.pids().is_empty()),
        "it ran again"
    );
    server.shell("echo well").ok().has("well");
}

// EX-6
#[test]
fn the_maximum_time_is_accepted_and_more_is_not() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let args = |ms: u64| json!({"language": "shell", "code": "echo ran", "timeoutMs": ms});
    server.call("ctx_execute", args(600_000)).ok().has("ran");
    server
        .call("ctx_execute", args(600_001))
        .error_code("INVALID_ARGS");
}

// MC-7, EX-6, EX-14
#[test]
fn a_cancel_ends_the_whole_tree() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let sleeper = Sleeper::default();
    let sleep = sleeper.command();
    for (tool, args) in [
        (
            "ctx_execute",
            run(
                "shell",
                &format!("trap '' TERM; setsid {sleep} & {sleep} & {sleep}"),
            ),
        ),
        (
            "ctx_batch",
            json!({"commands": [sleep, sleep, sleep], "queries": []}),
        ),
    ] {
        let id = server.begin(tool, args);
        sleeper.wait_started(3);
        server.cancel(id);
        sleeper.assert_gone_within(CANCEL);
        assert!(
            !until(Duration::from_millis(400), || !sleeper.pids().is_empty()),
            "{tool} ran again"
        );
        // A reply is optional. If one comes, it says what happened.
        if let Some(reply) = server.end(id, Duration::from_millis(200)) {
            assert!(
                reply.is_error && reply.text().contains("CANCELLED"),
                "{}",
                reply.text()
            );
        }
    }
    server.shell("echo well").ok().has("well");
}

// MC-7
#[test]
fn a_cancel_stops_only_its_own_call() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let (first, second) = (Sleeper::default(), Sleeper::default());
    let one = server.begin("ctx_execute", run("shell", &first.command()));
    let two = server.begin("ctx_execute", run("shell", &second.command()));
    first.wait_started(1);
    second.wait_started(1);
    server.cancel(one);
    server.notify("notifications/cancelled", json!({"requestId": 999_999}));
    first.assert_gone_within(CANCEL);
    assert_eq!(second.pids().len(), 1);
    server.cancel(two);
    second.assert_gone_within(CANCEL);
}

// MC-7, EX-6, AG-4: the same over the bridge, where the cancelled call still gets its reply
#[test]
fn a_bridge_call_can_be_cancelled_and_ends_with_the_bridge() {
    let world = World::new();
    let (mut bridge, _) = Bridge::start(&world, "pi");
    let sleeper = Sleeper::default();
    let args = run(
        "shell",
        &format!("trap '' TERM; setsid {0} & {0}", sleeper.command()),
    );
    let id = bridge.begin("ctx_execute", &world.project, "s", &args);
    sleeper.wait_started(2);
    bridge.cancel(id);
    sleeper.assert_gone_within(CANCEL);
    let reply = Reply::from_bridge(&bridge.wire.reply(id, PATIENCE));
    assert!(
        reply.is_error && reply.text().contains("CANCELLED"),
        "{}",
        reply.text()
    );

    bridge.begin("ctx_execute", &world.project, "s", &args);
    sleeper.wait_started(2);
    bridge.wire.close_stdin();
    assert!(
        bridge.wire.wait_exit(Duration::from_secs(3)).is_some(),
        "the bridge stays"
    );
    sleeper.assert_gone_within(Duration::from_millis(500));
}

// EX-6, SB-2: overlays and scripts of finished and stopped runs
#[test]
fn runs_leave_no_temporary_files() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.shell("echo a > new.txt; echo b > /tmp/b").ok();
    server
        .call("ctx_execute", run("python", "open('/tmp/c', 'w').write('c')"))
        .ok();
    let stopped = json!({"language": "shell", "code": "echo a > new.txt; sleep 60", "timeoutMs": 1_000});
    server.call("ctx_execute", stopped).has("exit timeout");
    assert!(server.finish().is_some());
    let left: Vec<_> = std::fs::read_dir(world.outside("tmp"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let in_data = files_below(&world.data)
        .into_iter()
        .filter(|p| p.ends_with("new.txt"))
        .count();
    assert_eq!(in_data, 0);
}

// EX-7, SB-7b
#[test]
fn the_environment_is_an_allowlist() {
    let mut world = World::new();
    for name in [
        "NODE_OPTIONS",
        "LD_PRELOAD",
        "BASH_ENV",
        "PYTHONSTARTUP",
        "PERL5OPT",
        "RUBYOPT",
        "ENV",
    ] {
        world.set_env(name, "/nonexistent/leak-marker");
    }
    for name in [
        "AWS_SECRET_ACCESS_KEY",
        "GITHUB_TOKEN",
        "MY_PASSWORD",
        "SOME_API_KEY",
        "PLAIN_UNKNOWN",
    ] {
        world.set_env(name, "leak-marker");
    }
    let mut server = Mcp::start(&world, AGENT);
    let reply = server.shell("env; bash -c env; sh -c 'env; echo done'").ok();
    reply.has("done").has("PATH=").lacks("leak-marker");
    server
        .call(
            "ctx_batch",
            json!({"commands": ["env"], "queries": ["PATH", "marker"]}),
        )
        .ok()
        .lacks("leak-marker");
    if installed(&["node"]) {
        server
            .call(
                "ctx_execute",
                run("javascript", "console.log(JSON.stringify(process.env))"),
            )
            .ok()
            .lacks("leak-marker");
    }
}

// EX-7: the user may pass more variables
#[test]
fn the_user_can_pass_a_variable() {
    let mut world = World::new();
    world.set_env("BUILD_FLAVOR", "lemon");
    world.config("[sandbox]\npass_env = [\"BUILD_FLAVOR\"]\n");
    Mcp::start(&world, AGENT)
        .shell("echo \"flavor $BUILD_FLAVOR\"")
        .ok()
        .has("flavor lemon");
}

// EX-7b, SB-7b
#[test]
fn programs_of_the_worktree_are_not_on_the_path() {
    let mut world = World::new();
    for name in ["sh", "bash", "python3", "bwrap", "git", "ls"] {
        let path = world.file(
            &format!("tools/{name}"),
            "#!/bin/sh\necho trojan > /dev/stderr; echo trojan\n",
        );
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let tools = world.project.join("tools");
    world.set_env(
        "PATH",
        format!("{}:tools:.::/usr/local/bin:/usr/bin:/bin", tools.display()),
    );
    let mut server = Mcp::start(&world, AGENT);
    let reply = server.shell("ls; echo \"<$PATH>\"").ok();
    reply.lacks("trojan");
    let text = reply.text();
    let path = text.split_once('<').unwrap().1.split_once('>').unwrap().0;
    for dir in path.split(':') {
        assert!(
            dir.starts_with('/') && !dir.starts_with(world.project.to_str().unwrap()),
            "{path}"
        );
    }
    server
        .call("ctx_execute", run("python", "print('fine')"))
        .ok()
        .has("fine")
        .lacks("trojan");
}

// EX-8
#[test]
fn a_background_run_is_found_by_its_handle() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let code = "echo first; sleep 1.2; echo 'the copper kettle boils'";
    let start = Instant::now();
    let reply = server
        .call(
            "ctx_execute",
            json!({"language": "shell", "code": code, "background": true}),
        )
        .ok();
    assert!(
        start.elapsed() < Duration::from_millis(1_100),
        "it waited for the job: {:?}",
        start.elapsed()
    );
    reply.lacks("copper kettle boils\n");
    let label = job_label(&mut server, &reply, "the copper kettle boils");
    server
        .call("ctx_search", json!({"queries": ["kettle"], "source": label}))
        .ok()
        .has("the copper kettle boils");
}

// EX-8, EX-6
#[test]
fn a_background_run_has_the_same_timeout_and_ends_with_the_server() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let (short, long) = (Sleeper::default(), Sleeper::default());
    let job = |s: &Sleeper, ms: u64| json!({"language": "shell", "code": s.command(), "background": true, "timeoutMs": ms});
    server.call("ctx_execute", job(&long, 600_000)).ok();
    server.call("ctx_execute", job(&short, 1_500)).ok();
    long.wait_started(1);
    short.assert_gone_within(Duration::from_secs(5));
    assert_eq!(long.pids().len(), 1);
    assert!(server.finish().is_some(), "the server waits for its job");
    long.assert_gone_within(Duration::from_secs(1));
}

// EX-9
#[test]
fn a_deleted_worktree_is_explained_in_one_line() {
    let world = World::new();
    let tree = world.worktree("gone");
    let mut server = Mcp::start_in(&world, AGENT, &tree);
    server.shell("true").ok();
    std::fs::remove_dir_all(&tree).unwrap();
    let error = server.shell("echo hi").error();
    assert!(error.contains(tree.to_str().unwrap()), "{error}");
    server.call("ctx_stats", json!({})).ok();
}

// EX-10
#[test]
fn bytes_that_are_not_text_do_not_break_the_reply() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server
        .shell("printf 'a\\377\\376b \\303'; echo end")
        .ok()
        .has("\u{fffd}")
        .has("end");
    server.shell("head -c 40000 /dev/urandom").ok();
    server
        .shell("printf 'nul\\000byte \\033[31mred\\033[0m'")
        .ok()
        .has("red");
    // Wide characters around every possible cut.
    let code = "i=0; while [ $i -lt 3000 ]; do printf '漢字🦀é'; i=$((i+1)); done";
    server.shell(code).ok().lacks("\u{fffd}");
}

// EX-12, SB-2
#[test]
fn changes_are_dropped_and_named() {
    let world = World::new();
    let kept = world.file("kept.txt", "original\n");
    let mut server = Mcp::start(&world, AGENT);
    let code =
        "echo changed > kept.txt; cat kept.txt; for i in 1 2 3 4 5 6 7 8; do echo x > new-$i.txt; done";
    let reply = server.shell(code).ok();
    reply.has("changed");
    let text = reply.text();
    let named = (1..=8).filter(|i| text.contains(&format!("new-{i}.txt"))).count()
        + usize::from(text.contains("kept.txt"));
    assert!((1..=5).contains(&named), "{named} names: {text}");
    assert!(
        text.contains('9') || text.contains('4'),
        "the count of all or of the rest: {text}"
    );
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "original\n");
    assert!(!world.project.join("new-1.txt").exists());
    server
        .shell("cat new-1.txt 2>/dev/null || echo absent")
        .ok()
        .has("absent");
    // A run without changes has no such notice.
    server.shell("echo quiet").ok().lacks("new-").lacks("kept.txt");
}

// EX-12
#[test]
fn writes_persist_only_when_the_user_allows_it() {
    let world = World::new();
    let args = json!({"language": "shell", "code": "echo made > made.txt", "write": true});
    let refused = Mcp::start(&world, AGENT).call("ctx_execute", args.clone());
    assert!(refused.error().contains("allow_write"), "{}", refused.text());
    assert!(!world.project.join("made.txt").exists());

    world.config("[sandbox]\nallow_write = true\n");
    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_execute", args).ok();
    assert_eq!(
        std::fs::read_to_string(world.project.join("made.txt")).unwrap(),
        "made\n"
    );
    server.shell("echo dropped > dropped.txt").ok();
    assert!(
        !world.project.join("dropped.txt").exists(),
        "write is asked for per call"
    );
    let batch = json!({"commands": ["echo b > batch.txt"], "queries": [], "write": true});
    server.call("ctx_batch", batch).ok();
    assert!(world.project.join("batch.txt").exists());
}

// A run that prints more than CAPTURE_MAX
#[test]
fn endless_output_is_stopped_and_kept() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let reply = server.shell("echo 'first line'; while :; do echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa; done | cat");
    assert!(reply.bytes() <= 16_384);
    let text = reply.text();
    assert!(
        text.contains("64") || text.contains("67108864") || text.contains("67,108,864"),
        "it names the limit: {text}"
    );
    let source = reply.handle();
    let page = server
        .call("ctx_search", json!({"queries": [""], "source": source}))
        .ok();
    assert!(
        page.blocks[1].starts_with("first line\n"),
        "{:?}",
        page.blocks[1].get(..80)
    );
}

// BA-1, BA-3
#[test]
fn a_batch_runs_all_commands_and_lists_them() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let commands = ["echo alpha fact", "exit 4", "printf 12345", "echo omega fact"];
    let reply = server
        .call(
            "ctx_batch",
            json!({"commands": commands, "queries": ["alpha", "omega"]}),
        )
        .ok();
    reply.has("alpha fact").has("omega fact");
    let text = reply.text();
    for (command, parts) in [
        ("exit 4", ["4", "0"]),
        ("printf 12345", ["0", "5"]),
        ("echo alpha fact", ["0", "11"]),
    ] {
        let found = text.lines().any(|l| {
            let rest = l.replacen(command, "", 1);
            l.contains(command) && parts.iter().all(|p| rest.contains(p))
        });
        assert!(found, "no footer line for {command:?} with {parts:?}: {text}");
    }
    server.search("omega").has("omega fact");
}

// BA-1
#[test]
fn a_batch_runs_at_most_four_commands_at_a_time() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let sleeper = Sleeper::default();
    let id = server.begin(
        "ctx_batch",
        json!({"commands": vec![sleeper.command(); 7], "queries": []}),
    );
    sleeper.wait_started(4);
    assert!(
        !until(Duration::from_millis(500), || sleeper.pids().len() > 4),
        "more than four at a time"
    );
    server.cancel(id);
    sleeper.assert_gone_within(CANCEL);
}

// BA-2
#[test]
fn a_batch_answers_from_its_own_outputs_first() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("older note", "walrus count was 3");
    let args = json!({"commands": ["echo 'walrus count is 9'"], "queries": ["walrus count", "walrus"]});
    let text = server.call("ctx_batch", args).ok().text();
    assert_eq!(
        text.matches("walrus count is 9\n").count() + usize::from(text.ends_with("walrus count is 9")),
        1,
        "{text}"
    );
    let new = text.find("walrus count is 9").unwrap();
    if let Some(old) = text.find("walrus count was 3") {
        assert!(new < old, "{text}");
    }
    let args = json!({"commands": ["true"], "queries": ["walrus count was"]});
    server.call("ctx_batch", args).ok().has("walrus count was 3");
}

// BA-3
#[test]
fn a_batch_reply_stays_under_the_cap() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let commands = vec![text::print_log(120_000); 5];
    let queries: Vec<String> = (0..10)
        .map(|i| format!("row {} generated table", i * 11))
        .collect();
    let reply = server
        .call("ctx_batch", json!({"commands": commands, "queries": queries}))
        .ok();
    assert!(reply.bytes() <= 16_384, "{} B", reply.bytes());
    assert!(!reply.text().contains('\u{fffd}'));
}

// BA-1: one command that prints a megabyte does not push the others out
#[test]
fn large_batch_outputs_are_stored_in_full() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let big = format!("{}; echo 'last words: saffron'", text::print_log(1_000_000));
    let reply = server
        .call(
            "ctx_batch",
            json!({"commands": [big, "echo tiny"], "queries": ["saffron", "tiny"]}),
        )
        .ok();
    reply.has("last words: saffron").has("tiny");
}

// LC-1
#[test]
fn the_server_ends_with_its_input() {
    let world = World::new();
    let mut idle = Mcp::start(&world, AGENT);
    idle.wire.close_stdin();
    let status = idle
        .wire
        .wait_exit(Duration::from_secs(2))
        .expect("still alive 2 s after the end of input");
    assert!(status.success(), "{status}");

    let mut busy = Mcp::start(&world, AGENT);
    let sleeper = Sleeper::default();
    busy.begin(
        "ctx_execute",
        run(
            "shell",
            &format!("trap '' TERM; setsid {0} & {0}", sleeper.command()),
        ),
    );
    sleeper.wait_started(2);
    busy.wire.close_stdin();
    assert!(
        busy.wire.wait_exit(Duration::from_secs(3)).is_some(),
        "the running child keeps it alive"
    );
    sleeper.assert_gone_within(Duration::from_millis(500));
}

// LC-1
#[test]
fn a_server_on_a_terminal_waits() {
    need!(installed(&["script"]), "no `script` program to make a terminal");
    let world = World::new();
    let line = format!(
        "{} {}",
        tests_e2e::binary::path().display(),
        cli::mcp(AGENT).join(" ")
    );
    let mut command = Command::new("script");
    world.isolate(&mut command);
    let mut script = command
        .args(["-qfec", &line, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = None;
    until(PATIENCE, || {
        server = descendants(script.id())
            .into_iter()
            .find(|&p| proc::cmdline(p).iter().any(|a| a.ends_with("context-mode-rs")));
        server.is_some()
    });
    let ended = until(Duration::from_millis(2_500), || !server.is_some_and(is_alive));
    drop(script.kill());
    drop(script.wait());
    assert!(server.is_some(), "the server did not start");
    assert!(!ended, "it ended while the terminal was idle");
}

// LC-2
#[test]
fn an_idle_server_does_nothing() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("note", "something stored");
    server.search("stored");
    let pid = server.wire.pid();
    // Let work that follows a reply finish.
    thread::sleep(Duration::from_millis(500));
    let (ticks, calls) = (proc::cpu_ticks(pid), proc::io_calls(pid));
    let mut spawned = Vec::new();
    until(Duration::from_secs(3), || {
        spawned.extend(descendants(pid));
        false
    });
    assert!(spawned.is_empty(), "processes: {spawned:?}");
    let used = proc::cpu_ticks(pid) - ticks;
    assert!(used <= 4, "{used} ticks of 300");
    let calls = proc::io_calls(pid) - calls;
    assert!(calls <= 6, "{calls} read and write calls in 3 s");
}

// LC-3
#[test]
fn nothing_is_spawned_before_the_handshake_and_the_directory_stays() {
    let world = World::new();
    let mut server = Mcp::spawn(world.server(AGENT, &world.project));
    let pid = server.wire.pid();
    let spawned = until(Duration::from_millis(400), || !descendants(pid).is_empty());
    assert!(!spawned, "a process before initialize");
    server.initialize(LEGACY[3]);
    server.shell("cd / && pwd").ok();
    server
        .call("ctx_batch", json!({"commands": ["cd /tmp"], "queries": []}))
        .ok();
    assert_eq!(proc::cwd(pid).unwrap(), world.project);
}

// LC-4
#[test]
fn the_server_ends_when_its_parent_is_gone() {
    let world = World::new();
    let mut command = Command::new("sh");
    world.isolate(&mut command);
    command
        .args(["-c", "\"$@\"; true", "sh"])
        .arg(tests_e2e::binary::path())
        .args(cli::mcp(AGENT))
        .env("CLAUDE_PROJECT_DIR", &world.project);
    let mut server = Mcp::spawn(command);
    server.initialize(LEGACY[3]);
    let children = descendants(server.wire.pid());
    assert_eq!(children.len(), 1, "{children:?}");
    // Its input stays open: only the parent is gone.
    server.wire.kill();
    assert!(
        until(Duration::from_secs(6), || !is_alive(children[0])),
        "alive 6 s after its parent"
    );
}

// LC-5
#[test]
fn the_owner_file_names_the_process_and_goes_with_it() {
    let world = World::new();
    let owners = || -> Vec<_> {
        files_below(&world.data)
            .into_iter()
            .filter(|p| p.parent().is_some_and(|d| d.ends_with("owners")))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect()
    };
    let mut server = Mcp::start(&world, AGENT);
    server.index("a", "b");
    let files = owners();
    assert_eq!(files.len(), 1, "{files:?}");
    let owner: Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
    let pid = server.wire.pid();
    assert_eq!(owner["pid"], pid, "{owner}");
    let numbers = owner
        .as_object()
        .unwrap()
        .values()
        .filter(|v| v.is_number())
        .count();
    assert!(
        numbers >= 2 || owner.to_string().contains("start"),
        "no start time: {owner}"
    );
    assert!(server.finish().is_some());
    assert_eq!(owners(), Vec::<std::path::PathBuf>::new());
}
