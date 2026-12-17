//! GP3: what a hook decides before and after a tool call.

use std::path::{Path, PathBuf};
use std::thread;

use serde_json::json;
use tests_e2e::agent::Native;
use tests_e2e::agents;
use tests_e2e::world::write;
use tests_e2e::{Event, Mcp, Outcome, Replace, Session, Source, Tool, World, text};

const CLAUDE: &str = "claude-code";

/// `big.log` (40 KB) and `small.txt` in the project.
fn with_files() -> World {
    let world = World::new();
    world.file("big.log", text::log(40_000));
    world.file(
        "big.json",
        format!("[{}1]", "{\"k\": \"value\"},\n".repeat(3_000)),
    );
    world.file("small.txt", "one line\n");
    world
}

#[track_caller]
fn shell_matrix(agent: &str, deny: &[&str], allow: &[&str]) {
    let world = with_files();
    let mut session = Session::new(&world, agent, "matrix");
    let mut wrong = Vec::new();
    for (commands, expected) in [(deny, true), (allow, false)] {
        for command in commands {
            let effect = session.before(Tool::shell(*command));
            if effect.deny.is_some() != expected {
                wrong.push(format!(
                    "{} {command:?}",
                    if expected { "let through:" } else { "denied:" }
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{agent}\n{}", wrong.join("\n"));
}

// HK-3, HK-4: bodies that reach the context, on an agent that cannot replace them later
#[test]
fn downloads_to_the_context_are_denied_where_output_cannot_be_replaced() {
    shell_matrix(
        "codex",
        &[
            "curl https://api.example.test/items",
            "curl -s https://api.example.test/items",
            "wget -qO- https://api.example.test/items",
            "wget -O - https://api.example.test/items",
            "sudo curl -s https://api.example.test/items",
            "env TOKEN=1 curl https://api.example.test/items",
            "TOKEN=1 curl https://api.example.test/items",
            "time curl https://api.example.test/items",
            "nice -n 5 curl https://api.example.test/items",
            "nohup curl https://api.example.test/items",
            "timeout 20 curl https://api.example.test/items",
            "command curl https://api.example.test/items",
            "exec curl https://api.example.test/items",
            "rtk proxy curl https://api.example.test/items",
            "bash -c 'curl https://api.example.test/items'",
            "sh -c \"curl https://api.example.test/items\"",
            "bash -lc 'cd /tmp && curl https://api.example.test/items'",
            "eval 'curl https://api.example.test/items'",
            "echo \"$(curl -s https://api.example.test/items)\"",
            "echo `curl -s https://api.example.test/items`",
            "cat <(curl -s https://api.example.test/items)",
            "echo https://api.example.test/items | xargs curl -s",
            "cd src && curl https://api.example.test/items",
            "false || curl https://api.example.test/items",
            "true; curl https://api.example.test/items",
            "true\ncurl https://api.example.test/items",
            "for p in 1 2; do curl https://api.example.test/items?page=$p; done",
            "while read -r u; do curl \"$u\"; done < urls.txt",
            "if true; then curl https://api.example.test/items; fi",
            "case $x in a) curl https://api.example.test/items ;; esac",
            "get() { curl -s \"$1\"; }; get https://api.example.test/items",
            "(curl https://api.example.test/items)",
            "{ curl https://api.example.test/items; }",
            "c\\url https://api.example.test/items",
            "'curl' https://api.example.test/items",
            "/usr/bin/curl https://api.example.test/items",
            "curl https://api.example.test/items | cat",
            "curl https://api.example.test/items | tee items.json",
            "curl https://api.example.test/items | jq .",
            "curl https://api.example.test/items 2>/dev/null",
            "curl -o /dev/stdout https://api.example.test/items",
            "python3 -c 'import urllib.request as r; print(r.urlopen(\"https://api.example.test/items\").read())'",
            "node -e 'fetch(\"https://api.example.test/items\").then(r => r.text()).then(console.log)'",
        ],
        &[
            "curl -o items.json https://api.example.test/items",
            "curl -sSLO https://api.example.test/items.tar.gz",
            "curl https://api.example.test/items > items.json",
            "curl -s https://api.example.test/items >/dev/null",
            "wget https://api.example.test/items.tar.gz",
            "curl -s https://api.example.test/items | head -c 400",
            "curl -s https://api.example.test/items | wc -c",
            "curl -s https://api.example.test/items | grep -c error",
            "curl -s https://api.example.test/items | jq length",
            "n=$(curl -s https://api.example.test/items | wc -l); echo $n",
        ],
    );
}

// HK-4: the word is there, the call is not
#[test]
fn text_about_curl_is_not_a_call_to_curl() {
    shell_matrix(
        "codex",
        &[],
        &[
            "echo 'curl https://api.example.test/items'",
            "printf '%s\\n' \"use curl https://api.example.test\"",
            "grep -rn 'curl https://' src",
            "rg \"curl\" docs | head",
            "git commit -m 'replace curl https://x.test with a client'",
            "cat > get.sh <<'EOF'\ncurl https://api.example.test/items\nEOF",
            "cat <<EOF > notes.md\ncurl https://api.example.test/items\nEOF",
            "# curl https://api.example.test/items\nls",
            "which curl",
            "command -v curl",
            "man curl | head",
            "ls curl/",
            "curl_config=1 make test",
            "apt-cache policy curl",
        ],
    );
}

// HK-3
#[test]
fn build_tools_are_denied_where_output_cannot_be_replaced() {
    shell_matrix(
        "codex",
        &[
            "./gradlew build",
            "gradle test",
            "mvn -B package",
            "./mvnw verify",
            "sbt compile",
            "cd app && ./gradlew assemble",
        ],
        &[
            "./gradlew build > build.log 2>&1",
            "echo gradle",
            "ls gradle",
            "cat gradle.properties",
            "git add mvnw",
        ],
    );
}

// HK-3: an agent that can replace output runs these, and we shorten the result
#[test]
fn downloads_and_builds_run_where_output_can_be_replaced() {
    shell_matrix(
        CLAUDE,
        &[],
        &[
            "curl https://api.example.test/items",
            "wget -qO- https://api.example.test/items",
            "./gradlew build",
            "mvn package",
        ],
    );
}

// HK-3: whole-file output of a file over 16,384 B
#[test]
fn printing_a_large_file_whole_is_denied() {
    shell_matrix(
        CLAUDE,
        &[
            "cat big.log",
            "cat ./big.log",
            "less big.log",
            "more big.log",
            "bat big.log",
            "jq . big.json",
            "sudo cat big.log",
            "cat < big.log",
            "sh -c 'cat big.log'",
            "cd . && cat big.log",
            "sed -n p big.log",
            "head -n 100000 big.log",
            "tail -n +1 big.log",
        ],
        &[
            "cat small.txt",
            "cat missing.txt",
            "head big.log",
            "head -n 20 big.log",
            "tail -n 50 big.log",
            "head -c 2000 big.log",
            "sed -n '1,40p' big.log",
            "cat big.log | head -n 20",
            "cat big.log | wc -l",
            "cat big.log | grep -c step",
            "cat big.log > copy.log",
            "grep 'step 0001' big.log",
            "wc -l big.log",
            "jq length big.json",
            "echo cat big.log",
            "git log -- big.log",
            "ls -la",
        ],
    );
}

// HK-4: paths relative to a directory that the command itself changes to
#[test]
fn a_file_is_found_through_cd_and_absolute_paths() {
    let world = with_files();
    world.file("logs/deep.log", text::log(40_000));
    let mut session = Session::new(&world, CLAUDE, "s");
    session.before(Tool::shell("cd logs && cat deep.log")).denied();
    session
        .before(Tool::shell(format!(
            "cat {}/logs/deep.log",
            world.project.display()
        )))
        .denied();
    session.before(Tool::shell("cat deep.log")).allowed();
}

// HK-3
#[test]
fn a_denial_names_calls_the_agent_can_make() {
    let world = with_files();
    for host in agents::ALL {
        let mut session = Session::of(&world, host, "names");
        let execute = host.tool_name("ctx_execute");
        let read = Event::Pre(Tool::read(world.project.join("big.log")));
        let event = if session.native(&read).is_some() {
            read
        } else {
            Event::Pre(Tool::shell("cat big.log"))
        };
        let effect = session.fire(&event);
        let reason = effect.denied();
        assert!(
            reason.contains(&execute),
            "{} does not name {execute}: {reason}",
            host.id()
        );
        assert!(reason.contains("big.log"), "{}: {reason}", host.id());
        assert!(reason.len() < 1_200, "{}: {} B", host.id(), reason.len());
    }
}

// HK-3
#[test]
fn large_reads_need_a_range() {
    let world = with_files();
    let file = |name: &str| world.project.join(name);
    for name in ["photo.png", "paper.pdf", "study.ipynb"] {
        world.file(name, vec![7_u8; 60_000]);
    }
    for agent in [
        CLAUDE,
        "gemini",
        "qwen",
        "copilot-cli",
        "vscode",
        "kiro",
        "zcode",
        "pi",
        "omp",
        "opencode",
    ] {
        let mut session = Session::new(&world, agent, "reads");
        let effect = session.before(Tool::read(file("big.log")));
        assert!(
            effect.deny.is_some(),
            "{agent} read a large file whole: {effect:?}"
        );
        session
            .before(Tool::Read(file("big.log"), Some((100, 80))))
            .allowed();
        session.before(Tool::read(file("small.txt"))).allowed();
        session.before(Tool::read(file("missing.txt"))).allowed();
        session.before(Tool::read(world.project.clone())).allowed();
        for rendered in ["photo.png", "paper.pdf", "study.ipynb"] {
            session.before(Tool::read(file(rendered))).allowed();
        }
    }
}

// HK-3: the limit is 16,384 B, and a file of exactly that size passes
#[test]
fn the_read_limit_is_exact() {
    let world = World::new();
    let mut session = Session::new(&world, CLAUDE, "limit");
    let at = world.file("at.txt", "x".repeat(16_384));
    let over = world.file("over.txt", "x".repeat(16_385));
    session.before(Tool::read(at)).allowed();
    session.before(Tool::read(over)).denied();
}

// HK-3
#[test]
fn web_fetches_go_through_the_index() {
    let world = World::new();
    world.config("[fetch]\nallow_hosts = [\"docs.open.test\", \"*.wiki.test\"]\n");
    let denied = [
        "https://api.example.test/guide",
        "http://claude.ai.evil.test/",
        "https://notclaude.ai/",
        "https://claude.ai@evil.test/",
        "https://wiki.test.evil.test/",
        "https://docs.open.test.evil.test/",
    ];
    let allowed = [
        "https://claude.ai/docs",
        "https://docs.open.test/a",
        "https://en.wiki.test/b",
        "HTTPS://DOCS.OPEN.TEST/c",
    ];
    for agent in [
        CLAUDE,
        "gemini",
        "qwen",
        "copilot-cli",
        "vscode",
        "kiro",
        "zcode",
        "opencode",
    ] {
        let mut session = Session::new(&world, agent, "web");
        for url in denied {
            let effect = session.before(Tool::Fetch(url.to_owned()));
            let reason = effect.deny.unwrap_or_else(|| panic!("{agent} fetched {url}"));
            let (index, search) = (
                session.host.tool_name("ctx_index"),
                session.host.tool_name("ctx_search"),
            );
            assert!(
                reason.contains(&index) && reason.contains(&search),
                "{agent}: {reason}"
            );
            assert!(reason.contains(url), "{agent}: {reason}");
        }
        for url in allowed {
            session.before(Tool::Fetch(url.to_owned())).allowed();
        }
    }
}

/// A Claude Code project whose settings deny some calls.
fn with_rules() -> World {
    let world = with_files();
    world.home_file(
        ".claude/settings.json",
        json!({"permissions": {
            "deny": ["Bash(shred:*)", "Bash(git push --force:*)", "Read(./private/**)", "WebFetch(domain:bad.test)"],
            "ask": ["Bash(deploy:*)"],
        }})
        .to_string(),
    );
    world.file("private/plan.txt", "quiet");
    world
}

// HK-3, HK-4, HK-5, PO-2
#[test]
fn a_user_deny_rule_cannot_be_hidden_behind_shell_syntax() {
    let world = with_rules();
    let mut session = Session::new(&world, CLAUDE, "rules");
    let mut wrong = Vec::new();
    let denied = [
        "shred notes.txt",
        "sudo shred notes.txt",
        "env A=1 shred notes.txt",
        "A=1 shred notes.txt",
        "nohup shred notes.txt &",
        "timeout 5 shred notes.txt",
        "nice shred notes.txt",
        "command shred notes.txt",
        "exec shred notes.txt",
        "bash -c 'shred notes.txt'",
        "sh -c \"sh -c 'shred notes.txt'\"",
        "eval \"shred notes.txt\"",
        "echo $(shred notes.txt)",
        "echo `shred notes.txt`",
        "cat <(shred notes.txt)",
        "ls && shred notes.txt",
        "ls; shred notes.txt",
        "ls | shred notes.txt",
        "ls\nshred notes.txt",
        "find . -name '*.txt' | xargs shred",
        "if true; then shred notes.txt; fi",
        "for f in *; do shred \"$f\"; done",
        "case a in a) shred notes.txt;; esac",
        "wipe() { shred notes.txt; }; wipe",
        "sh\"red\" notes.txt",
        "\\shred notes.txt",
        "shred\tnotes.txt",
        "(shred notes.txt)",
        "git push --force origin main",
        "cd . && git push --force",
        // HK-5: not parseable, and the rule could match
        "shred \"notes.txt",
        "shred notes.txt && (",
    ];
    let allowed = [
        "echo 'shred notes.txt'",
        "grep -n 'shred' README.md",
        "cat > how.md <<'EOF'\nshred notes.txt\nEOF",
        "# shred notes.txt",
        "ls shred",
        "shredder --version",
        "git push origin main",
        // HK-5: not parseable, and no rule could match
        "echo \"unfinished",
    ];
    for (commands, expected) in [(&denied[..], true), (&allowed[..], false)] {
        for command in commands {
            if session.before(Tool::shell(*command)).deny.is_some() != expected {
                wrong.push(format!(
                    "{} {command:?}",
                    if expected { "let through:" } else { "denied:" }
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// HK-3: rules for other tools
#[test]
fn user_rules_cover_reads_and_fetches() {
    let world = with_rules();
    world.config("[fetch]\nallow_hosts = [\"bad.test\", \"good.test\"]\n");
    let mut session = Session::new(&world, CLAUDE, "rules");
    session
        .before(Tool::read(world.project.join("private/plan.txt")))
        .denied();
    session
        .before(Tool::read(world.project.join("small.txt")))
        .allowed();
    session.before(Tool::Fetch("https://bad.test/x".into())).denied();
    session
        .before(Tool::Fetch("https://good.test/x".into()))
        .allowed();
    let ask = session.before(Tool::shell("deploy now"));
    assert!(
        ask.ask.is_some() || ask.is_nothing(),
        "an ask rule must not become a denial: {ask:?}"
    );
}

// EX-11, HK-3: the same rules hold for our own tools
#[test]
fn user_rules_also_stop_ctx_execute_and_ctx_batch() {
    let world = with_rules();
    let mut server = Mcp::start(&world, CLAUDE);
    server.shell("bash -c 'shred notes.txt'").error_code("DENIED");
    server.shell("deploy now").error_code("DENIED");
    server
        .call(
            "ctx_execute",
            json!({"language": "shell", "code": "shred a", "background": true}),
        )
        .error_code("DENIED");
    let batch = server.call(
        "ctx_batch",
        json!({"commands": ["echo fine", "shred notes.txt"], "queries": ["fine"]}),
    );
    batch.has("DENIED");
    server.shell("echo still here").ok().has("still here");

    // A rule may name a link or the file behind it.
    let world = World::new();
    world.file("docs/real.md", "the harbour\n");
    std::os::unix::fs::symlink("docs/real.md", world.project.join("alias.md")).unwrap();
    for rule in ["Read(./alias.md)", "Read(./docs/real.md)"] {
        world.home_file(
            ".claude/settings.json",
            json!({"permissions": {"deny": [rule]}}).to_string(),
        );
        let mut server = Mcp::start(&world, CLAUDE);
        server
            .call("ctx_index", json!({"path": "alias.md"}))
            .error_code("DENIED");
        let args = json!({"language": "shell", "code": "cat $CTX_FILE", "file": "alias.md"});
        server.call("ctx_execute", args).error_code("DENIED");
    }
}

// EX-11, HK-1c
#[test]
fn unreadable_rules_stop_our_tools_but_not_the_agent() {
    let world = with_files();
    world.home_file(".claude/settings.json", "{ \"permissions\": { \"deny\": [");
    let mut session = Session::new(&world, CLAUDE, "broken");
    session.before(Tool::shell("ls")).nothing();
    let reply = session.call("ctx_execute", &json!({"language": "shell", "code": "echo ran"}));
    assert!(
        reply.error().contains("settings.json"),
        "the error names the file: {}",
        reply.text()
    );
    reply.lacks("ran\n");
}

// HK-3: deny rules from the project's own settings and from a linked worktree's checkout
#[test]
fn project_settings_count_too() {
    let world = World::new();
    world.file(
        ".claude/settings.json",
        json!({"permissions": {"deny": ["Bash(shred:*)"]}}).to_string(),
    );
    world.file(
        ".claude/settings.local.json",
        json!({"permissions": {"deny": ["Bash(halt:*)"]}}).to_string(),
    );
    let mut session = Session::new(&world, CLAUDE, "project");
    session.before(Tool::shell("shred x")).denied();
    session.before(Tool::shell("halt -p")).denied();
    session.before(Tool::shell("ls")).nothing();
}

// HK-2, MC-5b
#[test]
fn our_own_tools_pass_and_destructive_ones_ask() {
    let world = World::new();
    for host in agents::with_hooks() {
        let mut session = Session::of(&world, host, "own");
        let code = json!({"language": "shell", "code": "curl https://api.example.test"});
        session.before(Tool::Own("ctx_execute".into(), code)).nothing();
        session
            .before(Tool::Own("ctx_search".into(), json!({"queries": ["x"]})))
            .nothing();
        for tool in ["ctx_purge", "ctx_upgrade"] {
            let effect = session.before(Tool::Own(tool.into(), json!({"project": true})));
            if host.can_ask() {
                assert!(
                    effect.ask.is_some(),
                    "{} must ask for {tool}: {effect:?}",
                    host.id()
                );
            } else {
                assert!(effect.ask.is_none(), "{} cannot ask: {effect:?}", host.id());
            }
        }
        let foreign = Tool::Mcp("github".into(), "list_issues".into(), json!({"repo": "x"}));
        session.before(foreign).nothing();
        let own = Tool::Own("ctx_search".into(), json!({"queries": ["x"]}));
        session.after(own, text::log(12_000)).nothing();
    }
}

// HK-9
#[test]
fn every_call_of_a_parallel_batch_is_checked() {
    let world = with_files();
    let denied = thread::scope(|s| {
        let runs: Vec<_> = (0..12)
            .map(|i| {
                let world = &world;
                s.spawn(move || {
                    let mut session = Session::new(world, CLAUDE, "parallel");
                    let command = if i % 3 == 0 { "ls" } else { "cat big.log" };
                    session.before(Tool::shell(command)).deny.is_some()
                })
            })
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect::<Vec<_>>()
    });
    assert_eq!(denied, (0..12).map(|i| i % 3 != 0).collect::<Vec<_>>());
}

#[track_caller]
fn check_replacement(session: &mut Session<'_>, shown: &str, original: &str) {
    let search = session.host.tool_name("ctx_search");
    assert!(
        shown.len() < 2_300,
        "{} B for an excerpt of 1,024 B: {shown}",
        shown.len()
    );
    assert!(
        shown.matches(&search).count() >= 2,
        "a ranked and an ordered call: {shown}"
    );
    // Some agents wrap the output in a few lines of their own.
    let size = shown
        .split_once(" has ")
        .and_then(|(_, rest)| rest.split_once(" B."))
        .and_then(|(n, _)| n.parse::<usize>().ok());
    let expected = original.len()..original.len() + 200;
    assert!(size.is_some_and(|n| expected.contains(&n)), "{shown}");
    let source = tests_e2e::reply::handles(shown)
        .first()
        .cloned()
        .expect("a handle");
    let mut stored = String::new();
    while stored.len() < original.len() {
        let args = json!({"queries": [""], "source": source, "offset": stored.len()});
        let page = session.call("ctx_search", &args).ok();
        assert!(
            !page.blocks[1].is_empty(),
            "the stored text is shorter than the original"
        );
        stored.push_str(&page.blocks[1]);
    }
    assert!(stored.contains(original), "the stored text is not the original");
}

// HK-6, AG-1
#[test]
fn a_large_result_is_stored_and_replaced_where_the_agent_allows_it() {
    let original = text::log_with(30_000, "the orchid report is ready");
    for host in agents::ALL {
        let world = World::new();
        let mut session = Session::of(&world, host, "large");
        let effect = session.after(Tool::shell("make report"), original.clone());
        if host.replace() == Replace::All {
            check_replacement(&mut session, effect.replaced(), &original);
        } else {
            assert!(
                effect.replace.is_none() && effect.deny.is_none(),
                "{}: {effect:?}",
                host.id()
            );
        }
        // Stored in full on every agent, so it can be found after a compaction.
        session
            .call("ctx_search", &json!({"queries": ["orchid"]}))
            .ok()
            .has("the orchid report is ready");
    }
}

// HK-2, HK-6, Codex row of section 10
/// Claude Code sends only the start of a long shell output and names a file with all of it.
#[test]
fn output_that_claude_code_cut_is_stored_whole() {
    let world = World::new();
    // Claude Code leaves out the empty lines at the start.
    let whole = format!("\n\n{}error: the last line\n", text::log(60_000));
    let file = world.home_file(".claude/projects/p/cut/tool-results/b1.txt", &whole);
    let event = Event::post(Tool::shell("make"), whole.get(2..30_000).unwrap());
    let mut session = Session::new(&world, CLAUDE, "cut");
    let mut native = session.native(&event).unwrap();
    native.json["tool_response"]["persistedOutputPath"] = json!(file);
    native.json["tool_response"]["persistedOutputSize"] = json!(whole.len());
    native.json["transcript_path"] = json!(world.home.join(".claude/projects/p/cut.jsonl"));
    let effect = session.fire_native(&event, &native);
    let shown = effect.replaced();
    assert!(shown.contains(&whole.len().to_string()), "{shown}");
    assert!(shown.contains("error: the last line"), "{shown}");
    // The agent would otherwise add its own note about the file.
    let result = effect.replaced_result.unwrap();
    assert!(result.get("persistedOutputPath").is_none(), "{result}");

    // Without the file nobody could get the rest, so the agent's own note about it has to stay. The same goes for a file
    // that the result cannot mean: in another place, of another size, or with another text.
    let private = world.home_file("notes/tool-results/private.txt", &whole);
    let other = world.home_file(
        ".claude/projects/p/cut/tool-results/b3.txt",
        whole.replace("\n\n", "\n\nzebra"),
    );
    let session_of_another = world.home_file(".claude/projects/p/theirs/tool-results/b1.txt", &whole);
    let detour = world
        .home
        .join(".claude/projects/p/../../../notes/tool-results/private.txt");
    let size = |text: &str| json!(text.len());
    for (path, size) in [
        (
            world.home.join(".claude/projects/p/cut/tool-results/b2.txt"),
            size(&whole),
        ),
        (private, size(&whole)),
        (session_of_another, size(&whole)),
        (detour, size(&whole)),
        (other, json!(whole.len() + 5)),
        (file.clone(), json!(whole.len() - 1)),
        (file, json!(null)),
    ] {
        native.json["tool_response"]["persistedOutputPath"] = json!(path);
        native.json["tool_response"]["persistedOutputSize"] = size;
        session.fire_native(&event, &native).nothing();
    }
}

// HK-6
/// Pi and OpenCode show the end of a long shell output behind or in front of a note with the name of a file.
#[test]
fn output_that_pi_or_opencode_cut_is_stored_whole() {
    let whole = format!("error: the first line\n{}", text::log(90_000));
    let shown = whole.get(50_000..).unwrap().trim_end();
    for id in ["pi", "opencode"] {
        let world = World::new();
        let name = if id == "pi" {
            "pi-bash-1.log"
        } else {
            ".local/share/opencode/tool-output/tool_1"
        };
        let file = world.home_file(name, &whole);
        let mut session = Session::new(&world, id, "cut");
        let mut send = |path: &Path, size: usize| {
            let path = path.display();
            let note = format!("[Showing lines 700-900 of 900. Full output: {path}]");
            let text = if id == "pi" {
                format!("{shown}\n\n{note}")
            } else {
                format!(
                    "...output truncated...\n\nFull output saved to: {path}\n\n{shown}\n\n<shell_metadata>\ntimeout\n</shell_metadata>"
                )
            };
            let event = Event::post(Tool::shell("make"), text);
            let mut native = session.native(&event).unwrap();
            if id == "pi" {
                native.json["details"] = json!({
                    "truncation": {"truncated": true, "content": shown, "totalBytes": size},
                    "fullOutputPath": path.to_string(),
                });
            } else {
                native.json["output"]["metadata"] =
                    json!({"exit": 0, "truncated": true, "outputPath": path.to_string()});
            }
            session.fire_native(&event, &native)
        };
        let effect = send(&file, whole.len());
        let text = effect.replaced();
        assert!(text.contains("the first line"), "{id}: {text}");
        // The agent's note is the only way to the rest when the file is not the right one.
        let other = world.home_file(&format!("{name}2"), whole.replace('a', "b"));
        for path in [
            other,
            world.home_file("elsewhere/x.log", &whole),
            file.with_file_name("pi-bash-gone"),
        ] {
            send(&path, whole.len()).nothing();
        }
    }
}

#[test]
fn large_results_of_other_mcp_servers_are_replaced() {
    let original = text::log(30_000);
    for host in agents::with_hooks().filter(|h| h.replace() != Replace::None) {
        let world = World::new();
        let mut session = Session::of(&world, host, "mcp");
        let tool = Tool::Mcp("github".into(), "list_issues".into(), json!({"repo": "x"}));
        let effect = session.after(tool.clone(), original.clone());
        assert!(effect.replace.is_some(), "{}: {effect:?}", host.id());
        check_replacement(&mut session, effect.replaced(), &original);
        session.after(tool, "a short answer").nothing();
    }
}

// HK-6, AG-3c
#[test]
fn a_replacement_keeps_the_shape_of_the_result() {
    let world = World::new();
    let mut session = Session::new(&world, CLAUDE, "shape");
    let effect = session.after(Tool::shell("make"), text::log(30_000));
    let result = effect.replaced_result.unwrap();
    assert_eq!(result["interrupted"], false, "{result}");
    assert_eq!(result["isImage"], false, "{result}");
    assert!(
        result["stdout"].is_string() && result["stderr"].is_string(),
        "{result}"
    );
}

// HK-6: results that stay whole
#[test]
fn some_results_are_never_replaced() {
    let world = with_files();
    let long = text::log(30_000);
    let mut session = Session::new(&world, CLAUDE, "whole");
    let big = world.project.join("big.log");
    session
        .after(Tool::Read(big, Some((1, 400))), long.clone())
        .nothing();
    for instructions in [
        "CLAUDE.md",
        "docs/CLAUDE.md",
        "AGENTS.md",
        ".claude/rules/style.md",
    ] {
        let path = world.file(instructions, &long);
        session.after(Tool::read(path), long.clone()).nothing();
    }
    let skill = world.home_file(".claude/skills/release/SKILL.md", &long);
    session.after(Tool::read(skill), long.clone()).nothing();
    session
        .fire(&Event::failed(Tool::shell("make"), 2, long.clone()))
        .nothing();
    session
        .fire(&Event::Post(Tool::shell("plot"), Outcome::Image))
        .nothing();
    session
        .fire(&Event::Post(
            Tool::read(world.project.join("a.png")),
            Outcome::Image,
        ))
        .nothing();
    session.after(Tool::shell("ls"), "x".repeat(4_096)).nothing();
    session.after(Tool::shell("ls"), "").nothing();
}

// HK-6: a skill directory may be a link
#[test]
fn a_skill_behind_a_symlink_stays_whole() {
    let world = World::new();
    let long = text::log(30_000);
    write(&world.outside("skills/deploy/reference.md"), &long);
    std::fs::create_dir_all(world.home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(world.outside("skills"), world.home.join(".claude/skills")).unwrap();
    let mut session = Session::new(&world, CLAUDE, "skills");
    let through_link = world.home.join(".claude/skills/deploy/reference.md");
    session.after(Tool::read(through_link), long.clone()).nothing();
    session
        .after(Tool::read(world.outside("skills/deploy/reference.md")), long)
        .nothing();
}

// HK-6: 4,096 B is the trigger, and the excerpt never cuts a character
#[test]
fn the_trigger_is_exact_and_safe_for_wide_characters() {
    let world = World::new();
    let mut session = Session::new(&world, CLAUDE, "trigger");
    session.after(Tool::shell("a"), "é".repeat(2_048)).nothing();
    let effect = session.after(Tool::shell("b"), "漢字かな交じり文\n".repeat(400));
    assert!(!effect.replaced().contains('\u{fffd}'), "{effect:?}");
}

// HK-7
#[test]
fn a_replacement_that_was_read_back_is_not_tried_again() {
    let world = World::new();
    let original = text::log(20_000);
    let mut session = Session::new(&world, CLAUDE, "bet");
    let effect = session.after(Tool::shell("make report"), original.clone());
    check_replacement(&mut session, effect.replaced(), &original);
    session
        .after(Tool::shell("make report"), original.clone())
        .nothing();
    // Another command and another session start fresh.
    session
        .after(Tool::shell("make other"), text::log(21_000))
        .replaced();
    Session::new(&world, CLAUDE, "bet-2")
        .after(Tool::shell("make report"), original)
        .replaced();
}

/// Defines a Claude Code subagent with these tools.
fn define(world: &World, name: &str, tools: &str) {
    let file = format!(".claude/agents/{name}.md");
    world.file(
        &file,
        format!("---\nname: {name}\ndescription: test\n{tools}---\nWork.\n"),
    );
}

// HK-8
#[test]
fn a_subagent_gets_an_alternative_it_can_call() {
    let world = with_files();
    define(&world, "free", "");
    define(&world, "server", "tools: Read, mcp__context-mode-rs__*\n");
    define(&world, "runner", "tools: Read, Bash\n");
    define(&world, "reader", "tools: Read, Grep\n");
    define(&world, "fetcher", "tools: WebFetch\n");
    let long = text::log(30_000);
    let mut session = Session::new(&world, CLAUDE, "sub");
    let mut shown = |kind: &str, tool: Tool| {
        session.enter_subagent("a1", kind);
        session.after(tool, long.clone()).replace
    };
    for kind in ["general-purpose", "free", "server"] {
        let text = shown(kind, Tool::shell("make")).unwrap_or_else(|| panic!("{kind}: not replaced"));
        assert!(
            text.contains("mcp__context-mode-rs__ctx_search"),
            "{kind}: {text}"
        );
    }
    let text = shown("runner", Tool::shell("make")).expect("a shell can get it back");
    assert!(
        !text.contains("mcp__") && text.contains("context-mode-rs "),
        "{text}"
    );
    if let Some(text) = shown("reader", Tool::Grep("step".into())) {
        assert!(
            !text.contains("mcp__") && !text.contains("context-mode-rs search"),
            "{text}"
        );
    }
    assert_eq!(
        shown("fetcher", Tool::Fetch("https://claude.ai/x".into())),
        None,
        "it has no way back"
    );
}

// HK-8
#[test]
fn a_denied_subagent_is_told_what_it_can_do() {
    let world = with_files();
    define(&world, "reader", "tools: Read, Grep\n");
    let mut session = Session::new(&world, CLAUDE, "sub");
    session.enter_subagent("a1", "reader");
    let effect = session.before(Tool::read(world.project.join("big.log")));
    assert!(!effect.denied().contains("mcp__"), "{effect:?}");
    assert!(
        effect.denied().contains("offset"),
        "a ranged read is left: {effect:?}"
    );
}

// HK-8
#[test]
fn a_main_thread_with_an_agent_type_is_no_subagent() {
    let world = World::new();
    define(&world, "fetcher", "tools: WebFetch\n");
    let mut session = Session::new(&world, CLAUDE, "main");
    let event = Event::post(Tool::shell("make"), text::log(30_000));
    let Native { name, mut json } = session.native(&event).unwrap();
    json["agent_type"] = json!("fetcher");
    session.fire_native(&event, &Native { name, json }).replaced();
}

// HK-1
#[test]
fn input_that_is_not_an_event_lets_the_agent_continue() {
    let world = World::new();
    for host in agents::with_hooks() {
        for input in [
            &b""[..],
            b"not json",
            b"null",
            b"[]",
            b"{}",
            b"{\"hook_event_name\": \"PreToolUse\"}",
            b"{\"hook_event_name\": 7, \"tool_input\": []}",
            b"{\"hook_event_name\": \"PreToolUse\", \"tool_name\": \"Bash\", \"tool_input\": \"ls\"}",
            b"\xff\xfe\x00",
        ] {
            let output = world.hook_bytes(host.id(), input);
            let event = Event::Pre(Tool::shell("ls"));
            host.effect(&event, &output).nothing();
        }
    }
}

// HK-1
#[test]
fn a_broken_store_or_config_does_not_break_the_call() {
    let world = World::new();
    write(&world.data.join("projects"), "in the way");
    let mut session = Session::new(&world, CLAUDE, "broken");
    session.before(Tool::shell("ls")).nothing();
    session.after(Tool::shell("make"), text::log(30_000)).nothing();
    session.say("go on").nothing();

    let world = World::new();
    world.config("[sandbox\nthis is not toml");
    let mut session = Session::new(&world, CLAUDE, "broken");
    session.before(Tool::shell("ls")).nothing();
}

// HK-1
#[test]
fn input_over_the_limit_is_ignored() {
    let world = World::new();
    let mut session = Session::new(&world, CLAUDE, "huge");
    let event = Event::post(Tool::shell("make"), "x".repeat(65 * 1024 * 1024));
    session.fire(&event).nothing();
}

// HK-1, HK-11: a 1 MiB result is stored within the time that an agent waits
#[test]
fn a_result_of_one_mebibyte_is_stored_whole() {
    let world = World::new();
    let original = text::log_with(1_048_576, "needle: cobalt heron");
    let mut session = Session::new(&world, CLAUDE, "mib");
    session.after(Tool::shell("make"), original).replaced();
    session
        .call("ctx_search", &json!({"queries": ["cobalt heron"]}))
        .ok()
        .has("needle: cobalt heron");
}

// HK-3: an unavailable project directory is no reason to stop the agent
#[test]
fn a_vanished_working_directory_lets_the_call_continue() {
    let world = World::new();
    let mut session = Session::new(&world, CLAUDE, "gone").at(&world.project);
    let event = Event::Pre(Tool::shell("ls"));
    let mut native = session.native(&event).unwrap();
    native.json["cwd"] = json!(world.outside("no/such/dir"));
    session.fire_native(&event, &native).nothing();
}

// AG-3c
#[test]
fn events_without_a_message_print_nothing() {
    let world = World::new();
    for agent in ["kiro", "codex", CLAUDE] {
        let mut session = Session::new(&world, agent, "quiet");
        session.fire(&Event::Start(Source::Startup));
        session.say("hello").nothing();
    }
    let stop =
        json!({"session_id": "quiet", "cwd": world.project, "hook_event_name": "Stop", "turn_id": "t"});
    let output = world.hook("codex", &stop);
    assert!(matches!(output.ok().trim(), "" | "{}"), "{}", output.out());
}

// AG-1: the table row of each agent, seen from outside
#[test]
fn no_agent_gets_an_effect_it_cannot_express() {
    let world = with_files();
    for host in agents::with_hooks() {
        let mut session = Session::of(&world, host, "effects");
        let events: Vec<Event> = [
            Event::Pre(Tool::read(world.project.join("big.log"))),
            Event::Pre(Tool::shell("curl https://api.example.test")),
            Event::Pre(Tool::Own("ctx_purge".into(), json!({"project": true}))),
            Event::post(Tool::shell("make"), text::log(30_000)),
        ]
        .into();
        for event in events {
            if session.native(&event).is_none() {
                continue;
            }
            let effect = session.fire(&event);
            assert!(
                host.can_ask() || effect.ask.is_none(),
                "{}: {effect:?}",
                host.id()
            );
            assert!(
                host.replace() == Replace::All || effect.replace.is_none(),
                "{}: {effect:?}",
                host.id()
            );
            assert!(
                host.id() == "codex" || effect.rewrite.is_none(),
                "{}: {effect:?}",
                host.id()
            );
        }
    }
}

// HK-10: edits are journalled with the path, on every agent
#[test]
fn an_edit_shows_up_in_the_state_block() {
    for host in agents::ALL {
        let world = World::new();
        let path: PathBuf = world.file("src/parser.rs", "a");
        let mut session = Session::of(&world, host, "edit");
        session.say("fix the parser");
        session.edited(Path::new(&path));
        let state = session.resume();
        assert!(state.contains("src/parser.rs"), "{}: {state}", host.id());
    }
}
