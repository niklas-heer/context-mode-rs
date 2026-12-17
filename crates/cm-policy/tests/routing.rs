//! What the built-in policy decides: HK-2 to HK-9, MC-5b.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice
)]

mod common;

use cm_core::agent::ReplaceScope;
use cm_core::event::{Route, ToolKind};
use cm_core::policy::{PolicyEngine as _, PostContext, PostDecision, PreDecision};
use common::{REPLACEABLE, agent, call, denial, fetch, outcome, read, rule_of, shell, world};

#[test]
fn hk3_web_fetch_names_the_index_call_with_the_url() {
    let world = world();
    let decision = world.pre(
        &agent(ReplaceScope::All),
        Route::Tools,
        fetch("https://docs.rs/regex"),
    );
    let (rule, reason) = denial(decision);
    assert_eq!(rule, "web_fetch");
    assert!(
        reason.contains(r#"mcp__cm__ctx_index(url: "https://docs.rs/regex")"#),
        "{reason}"
    );
    assert!(reason.contains("mcp__cm__ctx_search(queries:"), "{reason}");
    assert!(!reason.contains('\n'));
}

#[test]
fn hk3_allowed_hosts_pass() {
    let mut world = world();
    world.config.fetch.allow_hosts = vec!["*.example.com".to_owned(), "wiki.dev".to_owned()];
    let decide = |url: &str| world.pre(&agent(ReplaceScope::All), Route::Tools, fetch(url));
    for url in [
        "https://claude.ai/x",
        "https://a.example.com/",
        "https://WIKI.dev:8443/a?b",
    ] {
        assert_eq!(decide(url), PreDecision::Allow, "{url}");
    }
    for url in [
        "https://example.org/",
        "https://claude.ai.evil.com/",
        "https://claude.ai@evil.com/",
        "https://evil.com/claude.ai",
        "https://evil.com/#@claude.ai",
        "https://evil.com\\@claude.ai/",
    ] {
        assert_eq!(rule_of(&decide(url)), Some("web_fetch"), "{url}");
    }
}

#[test]
fn hk3_only_an_unbounded_read_of_a_large_text_is_denied() {
    let world = world();
    let large = world.file("big.log", 16_385);
    let limit = world.file("limit.log", 16_384);
    let decide =
        |path: &str, bounded| world.pre(&agent(ReplaceScope::All), Route::Tools, read(path, bounded));

    let (rule, reason) = denial(decide(&large, false));
    assert_eq!(rule, "large_read");
    assert!(
        reason.contains("16385 bytes") && reason.contains("offset and limit"),
        "{reason}"
    );
    assert!(
        reason.contains(&format!(
            "mcp__cm__ctx_execute(language: \"shell\", file: \"{large}\""
        )),
        "{reason}"
    );

    assert_eq!(decide(&large, true), PreDecision::Allow);
    assert_eq!(decide(&limit, false), PreDecision::Allow);
    assert_eq!(decide("/does/not/exist", false), PreDecision::Allow);
    assert_eq!(decide(world.dir().to_str().unwrap(), false), PreDecision::Allow);
    for name in [
        "a.png",
        "b.PDF",
        "c.ipynb",
        "CLAUDE.md",
        "x/SKILL.md",
        "AGENTS.md",
    ] {
        assert_eq!(
            decide(&world.file(name, 50_000), false),
            PreDecision::Allow,
            "{name}"
        );
    }
    // Relative to the directory of the request.
    assert_eq!(rule_of(&decide("big.log", false)), Some("large_read"));
}

#[test]
fn hk3_dumps_of_large_files_are_treated_like_reads() {
    let world = world();
    world.file("big.log", 20_000);
    world.file("big.json", 20_000);
    world.file("sub/deep.log", 20_000);
    world.file("small.log", 100);
    let decide = |command: &str| world.pre(&agent(ReplaceScope::All), Route::Tools, shell(command));
    for command in [
        "cat big.log",
        "cat ./big.log | cat",
        "less big.log",
        "more big.log",
        "bat big.log",
        "jq . big.json",
        "sed -n '1,$p' big.log",
        "tail -n +1 big.log",
        "head -n 100000 big.log",
        "tail -c 5M big.log",
        "cat < big.log",
        "cd sub && cat deep.log",
        "sudo cat big.log",
        "cat small.log big.log",
        "bash -c 'cat big.log'",
    ] {
        assert_eq!(rule_of(&decide(command)), Some("large_dump"), "{command}");
    }
    for command in [
        "cat small.log",
        "head -n 20 big.log",
        "head big.log",
        "tail -c 200 big.log",
        "head -n 1000 big.log",
        "sed -n '1,20p' big.log",
        "cat big.log | head -5",
        "cat big.log | wc -l",
        "cat big.log > copy.log",
        "cat big.log | grep -c x",
        "jq length big.json",
        "echo cat big.log",
        "cat missing.log",
    ] {
        assert_eq!(decide(command), PreDecision::Allow, "{command}");
    }
}

#[test]
fn hk3_http_and_builds_are_denied_only_where_output_cannot_be_replaced() {
    let world = world();
    for (command, rule) in [
        ("curl https://a.dev/x", "http_body"),
        ("wget -qO- https://a.dev/x", "http_body"),
        (
            "python3 -c \"import requests; print(requests.get('https://a.dev').text)\"",
            "http_body",
        ),
        (
            "node -e \"fetch('https://a.dev').then(r => r.text()).then(console.log)\"",
            "http_body",
        ),
        ("./gradlew build", "build_log"),
        ("mvn -q package", "build_log"),
        ("sbt compile", "build_log"),
    ] {
        for scope in [ReplaceScope::None, ReplaceScope::McpOnly] {
            let decision = world.pre(&agent(scope), Route::Tools, shell(command));
            assert_eq!(rule_of(&decision), Some(rule), "{command}");
        }
        assert_eq!(
            world.pre(&agent(ReplaceScope::All), Route::Tools, shell(command)),
            PreDecision::Allow
        );
    }
}

/// The body of an HTTP reply reaches stdout.
const PRINTS_BODY: &[&str] = &[
    "curl -s https://a.dev",
    "/usr/bin/curl https://a.dev",
    "FOO=1 curl https://a.dev",
    "env -u X A=b curl https://a.dev",
    "sudo -u me curl https://a.dev",
    "time curl https://a.dev",
    "nice -n 5 curl https://a.dev",
    "nohup curl https://a.dev",
    "timeout -s KILL 5 curl https://a.dev",
    "command curl https://a.dev",
    "exec curl https://a.dev",
    "rtk proxy curl https://a.dev",
    "echo https://a.dev | xargs -n 1 curl",
    "bash -c 'curl https://a.dev'",
    "sh -lc \"curl https://a.dev\"",
    "eval 'curl https://a.dev'",
    "echo $(curl https://a.dev)",
    "echo `curl https://a.dev`",
    "cat <(curl https://a.dev)",
    "case x in x) curl https://a.dev;; esac",
    "for i in 1 2; do curl https://a.dev/$i; done",
    "while true; do curl https://a.dev; done",
    "if true; then curl https://a.dev; fi",
    "get() { curl https://a.dev; }; get",
    "(curl https://a.dev)",
    "{ curl https://a.dev; }",
    "cd /tmp && curl https://a.dev",
    "curl https://a.dev 2>/dev/null",
    "curl https://a.dev | tee page.html",
    "curl https://a.dev | jq .",
    "curl https://a.dev | cat",
    "curl -o - https://a.dev",
    "x=$(curl https://a.dev); echo \"$x\"",
    "c\\url https://a.dev",
    "'curl' https://a.dev",
    "bash <<'EOF'\ncurl https://a.dev\nEOF",
    "true; curl https://a.dev &",
];

/// Nothing of a reply reaches stdout, or there is no request at all.
const PRINTS_NO_BODY: &[&str] = &[
    "cat <<EOF > notes.md\nRun curl https://a.dev to see it.\nEOF",
    "cat <<'EOF'\ncurl https://a.dev\nEOF",
    "cat <<-EOF\n\tcurl https://a.dev\n\tEOF",
    "cat <<< 'curl https://a.dev'",
    "echo 'curl https://a.dev'",
    "echo \"curl https://a.dev\"",
    "git commit -m 'use curl https://a.dev'",
    "grep -rn 'curl https://' .",
    "rg curl",
    "grep curl install.sh | head",
    "# curl https://a.dev",
    "ls # curl https://a.dev",
    "which curl",
    "command -v curl",
    "man curl",
    "curl --version",
    "apt install curl",
    "curl -o page.html https://a.dev",
    "curl -sSLo page.html https://a.dev",
    "curl --output=page.html https://a.dev",
    "curl -O https://a.dev/a.tgz",
    "curl https://a.dev > page.html",
    "curl https://a.dev >> page.html 2>&1",
    "curl https://a.dev &> /dev/null",
    "curl -I https://a.dev",
    "curl -s https://a.dev | head -c 300",
    "curl -s https://a.dev | wc -c",
    "curl -s https://a.dev | grep -c error",
    "curl -s https://a.dev | jq -r .version",
    "curl -s https://a.dev | jq length",
    "curl -s https://a.dev | sha256sum",
    "curl -s https://a.dev | tar xz",
    "curl -s https://a.dev | bash",
    "x=$(curl https://a.dev)",
    "wget https://a.dev/a.tgz",
    "wget -O page.html https://a.dev",
    "get() { curl https://a.dev; }",
    "(curl https://a.dev) > page.html",
    "for i in 1 2; do curl https://a.dev/$i; done > all.txt",
    "bash -c 'curl https://a.dev' > page.html",
    "[ \"$(curl -s https://a.dev)\" = ok ]",
];

#[test]
fn hk4_an_http_reply_counts_only_when_it_reaches_stdout() {
    let world = world();
    let decide = |command: &str| world.pre(&agent(ReplaceScope::None), Route::Tools, shell(command));
    let missed: Vec<_> = PRINTS_BODY
        .iter()
        .filter(|c| rule_of(&decide(c)) != Some("http_body"))
        .collect();
    let wrong: Vec<_> = PRINTS_NO_BODY
        .iter()
        .filter(|c| decide(c) != PreDecision::Allow)
        .collect();
    assert!(
        missed.is_empty() && wrong.is_empty(),
        "missed: {missed:#?}\nwrong: {wrong:#?}"
    );
}

#[test]
fn hk4_a_plain_get_names_its_url_and_another_request_a_file() {
    let world = world();
    let reason =
        |command: &str| denial(world.pre(&agent(ReplaceScope::None), Route::Tools, shell(command))).1;
    let plain = reason("curl -sL https://a.dev/x | cat");
    assert!(
        plain.contains(r#"mcp__cm__ctx_index(url: "https://a.dev/x")"#),
        "{plain}"
    );
    let posted = reason("curl -X POST -d a=b https://a.dev/x");
    assert!(posted.contains("mcp__cm__ctx_index(path:"), "{posted}");
    let local = reason("curl http://localhost:3000/x");
    assert!(local.contains("mcp__cm__ctx_index(path:"), "{local}");
}

#[test]
fn hk5_a_command_that_cannot_be_parsed_is_allowed_without_a_rule() {
    let world = world();
    for command in ["curl 'https://a.dev", "if then fi curl x", "echo $(", ""] {
        let decision = world.pre(&agent(ReplaceScope::None), Route::Tools, shell(command));
        assert_eq!(decision, PreDecision::Allow, "{command}");
    }
}

#[test]
fn hk8_every_route_gets_an_alternative_it_can_call() {
    let world = world();
    let large = world.file("big.log", 20_000);
    let decide = |route, kind| world.pre(&agent(ReplaceScope::None), route, kind);

    let (_, reason) = denial(decide(Route::Shell, shell("curl -s 'https://a.dev/x?a=1&b=2'")));
    assert!(
        reason.contains(r"context-mode-rs run -- 'curl -s '\''https://a.dev/x?a=1&b=2'\'''")
            && reason.contains("context-mode-rs search"),
        "{reason}"
    );
    let (_, reason) = denial(decide(Route::Shell, fetch("https://a.dev/x")));
    assert!(reason.contains("context-mode-rs run -- curl"), "{reason}");
    assert!(!reason.contains("ctx_"), "{reason}");

    let (_, reason) = denial(decide(Route::Read, read(&large, false)));
    assert!(reason.contains("offset and limit"), "{reason}");
    assert!(
        !reason.contains("ctx_") && !reason.contains("context-mode-rs"),
        "{reason}"
    );

    assert_eq!(decide(Route::Read, fetch("https://a.dev/x")), PreDecision::Allow);
    for kind in [
        read(&large, false),
        fetch("https://a.dev/x"),
        shell("curl https://a.dev"),
    ] {
        assert_eq!(decide(Route::None, kind), PreDecision::Allow);
    }
}

#[test]
fn hk8_the_command_in_the_alternative_passes_the_hook() {
    let world = world();
    let decide = |c: &str| world.pre(&agent(ReplaceScope::None), Route::Shell, shell(c));
    for command in ["curl -s https://a.dev", "./gradlew build | cat"] {
        let (_, reason) = denial(decide(command));
        let start = reason.find("context-mode-rs run").unwrap();
        let end = reason.find(", then").unwrap();
        assert_eq!(decide(&reason[start..end]), PreDecision::Allow, "{reason}");
    }
}

#[test]
fn hk9_the_same_engine_decides_every_call_of_a_batch() {
    let world = world();
    let engine = world.engine();
    let (ctx, agent) = (world.ctx(), agent(ReplaceScope::None));
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (engine, ctx, agent) = (&engine, &ctx, &agent);
            scope.spawn(move || {
                let command = if n % 2 == 0 { "curl https://a.dev" } else { "ls" };
                let decided = engine.pre_tool(ctx, agent, Route::Tools, &call(shell(command)));
                assert_eq!(rule_of(&decided.value).is_some(), n % 2 == 0);
            });
        }
    });
}

#[test]
fn mc5b_destructive_tools_ask_where_the_agent_can() {
    let world = world();
    let own = |tool: &str| ToolKind::Own {
        tool: tool.to_owned(),
    };
    let can_ask = agent(ReplaceScope::All);
    let mut cannot = can_ask;
    cannot.capabilities.ask = false;
    for tool in ["ctx_purge", "ctx_upgrade"] {
        assert!(matches!(
            world.pre(&can_ask, Route::Tools, own(tool)),
            PreDecision::Ask { .. }
        ));
        assert_eq!(world.pre(&cannot, Route::Tools, own(tool)), PreDecision::Allow);
    }
    // HK-2
    assert_eq!(
        world.pre(&can_ask, Route::Tools, own("ctx_execute")),
        PreDecision::Allow
    );
}

#[test]
fn hk6_only_large_plain_results_are_replaced() {
    let world = world();
    let large = "line\n".repeat(2_000);
    let small = "x".repeat(4_096);
    let replaced = |decision: &PostDecision| matches!(decision, PostDecision::Replace { budget: 1_024, .. });
    let grep = || ToolKind::Search {
        pattern: "x".to_owned(),
        path: None,
    };
    let mcp = || ToolKind::ForeignMcp {
        server: "db".to_owned(),
        tool: "query".to_owned(),
    };
    assert_eq!(
        world.post(shell("ls -R"), &small, REPLACEABLE).value,
        PostDecision::Keep
    );
    for kind in [shell("ls -R"), grep(), mcp(), read("/a/b.log", false)] {
        assert!(replaced(&world.post(kind, &large, REPLACEABLE).value));
    }
    for kind in [
        read("/a/b.log", true),
        read("/a/SKILL.md", false),
        shell("sed -n '1,400p' a.rs"),
        shell("head -n 500 a.rs"),
    ] {
        assert_eq!(world.post(kind, &large, REPLACEABLE).value, PostDecision::Store);
    }
    let own = ToolKind::Own {
        tool: "ctx_search".to_owned(),
    };
    assert_eq!(world.post(own, &large, REPLACEABLE).value, PostDecision::Keep);
    for post in [
        PostContext {
            route: Route::None,
            ..REPLACEABLE
        },
        PostContext {
            can_replace: false,
            ..REPLACEABLE
        },
        PostContext {
            instruction_file: true,
            ..REPLACEABLE
        },
        // HK-7
        PostContext {
            lost_bet: true,
            ..REPLACEABLE
        },
    ] {
        assert_eq!(
            world.post(shell("ls -R"), &large, post).value,
            PostDecision::Store
        );
    }
    let engine = world.engine();
    let (mut failed, mut image) = (outcome(&large), outcome(&large));
    failed.is_error = true;
    image.text_only = false;
    for result in [failed, image] {
        let decided = engine.post_tool(
            &world.ctx(),
            &agent(ReplaceScope::All),
            &call(shell("ls -R")),
            &result,
            REPLACEABLE,
        );
        assert_eq!(decided.value, PostDecision::Store);
    }
}
