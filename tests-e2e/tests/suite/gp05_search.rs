//! GP5: indexing, search, ordered reads and fetching.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use tests_e2e::http::{Response, Server};
use tests_e2e::world::write;
use tests_e2e::{Event, Mcp, Session, Source, Tool, World, text};

const AGENT: &str = "claude-code";

#[track_caller]
fn ask(server: &mut Mcp, args: Value) -> String {
    server.call("ctx_search", args).ok().text()
}

/// Position of each needle in `text`, which must be in this order.
#[track_caller]
fn in_order(text: &str, needles: &[&str]) {
    let at: Vec<usize> = needles
        .iter()
        .map(|n| {
            text.find(n)
                .unwrap_or_else(|| panic!("{n:?} is missing in: {text}"))
        })
        .collect();
    assert!(at.is_sorted(), "not in the order {needles:?}: {text}");
}

// IX-1
#[test]
fn a_folder_walk_respects_ignore_files() {
    let world = World::new();
    for (path, content) in [
        (
            ".gitignore",
            "build/\n*.tmp\n**/cache/*.dat\nlogs/**\n!logs/keep.md\nsecret-*\n",
        ),
        ("src/.gitignore", "*.gen\n!wanted.gen\n"),
        ("readme.md", "visible-root"),
        ("src/main.txt", "visible-main"),
        ("src/wanted.gen", "visible-negated"),
        ("src/other.gen", "hidden-generated"),
        ("build/out.txt", "hidden-build"),
        ("x.tmp", "hidden-tmp"),
        ("cache/a.dat", "hidden-zero-depth"),
        ("deep/er/cache/b.dat", "hidden-deep"),
        ("logs/keep.md", "visible-keep"),
        ("logs/drop.md", "hidden-log"),
    ] {
        world.file(path, content);
    }
    world.file("picture.bin", b"hidden-binary\0\x01\x02\xff".as_slice());
    write(&world.project.join(".git/notes.txt"), "hidden-gitdir");
    write(&world.outside("elsewhere/far.txt"), "hidden-outside");
    std::os::unix::fs::symlink(world.outside("elsewhere"), world.project.join("link")).unwrap();
    std::os::unix::fs::symlink("main.txt", world.project.join("src/.alias.txt")).unwrap();

    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_index", json!({"path": "."})).ok();
    for word in ["visible-root", "visible-main", "visible-negated", "visible-keep"] {
        server.search(word).has(word);
    }
    server.search("hidden").lacks("hidden-");
    assert_eq!(
        world.data_files_with("hidden-"),
        Vec::<std::path::PathBuf>::new(),
        "an ignored file is stored"
    );
}

// IX-1, SQ-3
#[test]
fn a_path_outside_the_project_is_refused() {
    let world = World::new();
    let outside = write(&world.outside("elsewhere/far.txt"), "far away");
    std::os::unix::fs::symlink(&outside, world.project.join("near.txt")).unwrap();
    // A sibling whose name starts like the project
    let sibling = write(&world.outside("work/app-private/x.txt"), "sibling");
    let mut server = Mcp::start(&world, AGENT);
    for path in [
        outside.to_str().unwrap(),
        "../../elsewhere/far.txt",
        "near.txt",
        sibling.to_str().unwrap(),
    ] {
        server
            .call("ctx_index", json!({"path": path}))
            .error_code("OUTSIDE_PROJECT");
        let args = json!({"language": "shell", "code": "cat \"$CTX_FILE\"", "file": path});
        server.call("ctx_execute", args).error_code("OUTSIDE_PROJECT");
    }
    server
        .call("ctx_index", json!({"path": "nowhere.txt"}))
        .error_code("NOT_FOUND");
}

// IX-2, SE-4
#[test]
fn markdown_chunks_keep_code_and_tables_whole() {
    let world = World::new();
    let filler = "Plain words that fill this section with text.\n".repeat(60);
    let code = (0..12)
        .map(|i| format!("let gadget_{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let doc = format!(
        "# Manual\n\n{filler}\n## Setup\n\n### Gadgets\n\n````md\nnested start\n```rust\n{code}```\nnested end\n````\n\n\
         {filler}\n## Matrix\n\n| Kelvin | Rankine |\n|---|---|\n\n{filler}\n## Last\n\nclosing remark\n"
    );
    let mut server = Mcp::start(&world, AGENT);
    server.index("manual", &doc);
    let hit = server.search("gadget_7");
    hit.has("nested start")
        .has("nested end")
        .has("gadget_0")
        .has("gadget_11");
    hit.has("Setup").has("Gadgets");
    server
        .search("Kelvin Rankine")
        .has("| Kelvin | Rankine |\n|---|---|");
    server.search("closing remark").has("Last");
    assert_eq!(server.read("manual", doc.len()), doc);
}

// IX-3
#[test]
fn json_chunks_carry_their_path() {
    let world = World::new();
    let items: Vec<Value> = (0..200)
        .map(|i| json!({"id": i, "note": format!("entry number {i} of the list")}))
        .collect();
    let doc = json!({"service": {"limits": {"burst": "ninety-nine"}}, "items": items});
    world.file("conf.json", serde_json::to_string_pretty(&doc).unwrap());
    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_index", json!({"path": "conf.json"})).ok();
    server.search("ninety-nine").has("service").has("limits");
    server.search("entry number 137").has("items").has("137");
}

// IX-4, IX-5
#[test]
fn a_web_page_becomes_readable_text() {
    let world = World::new();
    world.config("[fetch]\nallow_private_hosts = [\"127.0.0.1\"]\n");
    let site = Server::start(|_| {
        Response::html(
            "<html><head><title>T</title><style>.hidden-style{}</style><script>hiddenScript()</script></head><body>\
             <nav><a href='/a'>hidden-nav</a></nav><main><h1>Harbour guide</h1><h2>Moorings</h2>\
             <p>Boats tie up at <a href='/pier'>the long pier</a> &amp; wait.</p>\
             <ul><li>bring rope</li><li>bring fenders</li></ul>\
             <table><tr><th>Berth</th><th>Depth</th></tr><tr><td>B7</td><td>4 m</td></tr></table>\
             <pre><code>anchor --drop\n  --slowly</code></pre></main></body></html>",
        )
    });
    let mut server = Mcp::start(&world, AGENT);
    server
        .call(
            "ctx_index",
            json!({"url": site.url("/guide"), "source": "harbour"}),
        )
        .ok();
    let page = server
        .call("ctx_search", json!({"queries": [""], "source": "harbour"}))
        .ok();
    for part in [
        "# Harbour guide",
        "## Moorings",
        "the long pier",
        "&",
        "bring rope",
        "Berth",
        "B7",
        "anchor --drop\n  --slowly",
    ] {
        page.has(part);
    }
    page.lacks("hidden").lacks("<p>").lacks("&amp;");
}

// IX-5
#[test]
fn private_addresses_are_refused_at_every_hop() {
    let world = World::new();
    let secret = Server::start(|_| Response::html("<p>metadata secret</p>"));
    let port = secret.address.port();
    let mut server = Mcp::start(&world, AGENT);
    for url in [
        secret.url("/"),
        format!("http://localhost:{port}/"),
        format!("http://0.0.0.0:{port}/"),
        format!("http://[::1]:{port}/"),
        format!("http://[::ffff:127.0.0.1]:{port}/"),
        format!("http://2130706433:{port}/"),
        format!("http://0x7f.1:{port}/"),
        "http://169.254.169.254/latest/meta-data/".to_owned(),
        "http://10.0.0.1/".to_owned(),
        "http://192.168.1.1/".to_owned(),
        "http://[fe80::1]/".to_owned(),
        "http://[fd00::1]/".to_owned(),
        "file:///etc/passwd".to_owned(),
        "ftp://127.0.0.1/".to_owned(),
    ] {
        let error = server.call("ctx_index", json!({"url": url.clone()})).error();
        assert!(!error.contains("INTERNAL"), "{url}: {error}");
    }
    assert!(
        secret.requests().is_empty(),
        "a refused address was contacted: {:?}",
        secret.requests()
    );
}

// IX-5: an allowed host that redirects to a private one
#[test]
fn a_redirect_does_not_reach_a_host_that_is_not_allowed() {
    let world = World::new();
    world.config("[fetch]\nallow_private_hosts = [\"127.0.0.1\"]\n");
    let secret = Server::start(|_| Response::html("<p>internal</p>"));
    let target = format!("http://localhost:{}/", secret.address.port());
    let open = Server::start(move |r| match r.target.as_str() {
        "/away" => Response::redirect(&target),
        "/loop" => Response::redirect("/loop"),
        "/near" => Response::redirect("/page"),
        _ => Response::html("<p>a nearby page</p>"),
    });
    let mut server = Mcp::start(&world, AGENT);
    server
        .call("ctx_index", json!({"url": open.url("/near"), "source": "near"}))
        .ok();
    server.search("nearby").has("a nearby page");
    server
        .call("ctx_index", json!({"url": open.url("/away")}))
        .error();
    assert!(secret.requests().is_empty(), "{:?}", secret.requests());
    server
        .call("ctx_index", json!({"url": open.url("/loop")}))
        .error_code("FETCH");
    let hops = open.requests().iter().filter(|r| r.target == "/loop").count();
    assert!((10..=11).contains(&hops), "{hops} requests for 10 redirects");
}

// IX-5
#[test]
fn fetch_failures_are_one_line() {
    let world = World::new();
    world.config("[fetch]\nallow_private_hosts = [\"127.0.0.1\"]\n");
    let site = Server::start(|r| match r.target.as_str() {
        "/large" => Response {
            body: vec![b'a'; 21 * 1024 * 1024],
            ..Response::html("")
        },
        _ => Response::status(503),
    });
    let mut server = Mcp::start(&world, AGENT);
    let error = server
        .call("ctx_index", json!({"url": site.url("/down")}))
        .error_code("FETCH");
    assert!(error.contains("503"), "{error}");
    server
        .call("ctx_index", json!({"url": site.url("/large")}))
        .error_code("FETCH");
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    server
        .call("ctx_index", json!({"url": format!("http://{closed}/")}))
        .error_code("FETCH");
    server.call("ctx_index", json!({"url": "not a url"})).error();
}

// IX-5
#[test]
fn a_proxy_is_used_and_can_be_bypassed() {
    let mut world = World::new();
    world.config("[fetch]\nallow_private_hosts = [\"127.0.0.1\"]\n");
    let proxy = Server::start(|r| Response::html(&format!("<p>by proxy for {}</p>", r.target)));
    let direct = Server::start(|_| Response::html("<p>straight answer</p>"));
    world.set_env("HTTP_PROXY", proxy.url(""));
    world.set_env("http_proxy", proxy.url(""));
    // The name exists nowhere, so only the proxy can answer for it.
    let mut server = Mcp::start(&world, AGENT);
    server
        .call(
            "ctx_index",
            json!({"url": "http://far.example.test/page", "source": "far"}),
        )
        .ok();
    assert!(
        proxy
            .requests()
            .iter()
            .any(|r| r.target.contains("far.example.test/page")),
        "{:?}",
        proxy.requests()
    );
    server.search("proxy").has("by proxy for");

    world.set_env("NO_PROXY", "127.0.0.1");
    world.set_env("no_proxy", "127.0.0.1");
    let mut server = Mcp::start(&world, AGENT);
    server
        .call("ctx_index", json!({"url": direct.url("/near"), "source": "near"}))
        .ok();
    assert_eq!(direct.requests().len(), 1);
}

// IX-6, IX-7
#[test]
fn a_label_moves_and_a_handle_stays() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let old = server
        .index("notes", "the first version mentions saffron")
        .handle();
    let new = server
        .index("notes", "the second version mentions paprika")
        .handle();
    assert_ne!(old, new);
    let read = |server: &mut Mcp, source: &str| {
        server
            .call("ctx_search", json!({"queries": [""], "source": source}))
            .ok()
            .blocks[1]
            .clone()
    };
    assert_eq!(read(&mut server, "notes"), "the second version mentions paprika");
    assert_eq!(read(&mut server, &new), "the second version mentions paprika");
    assert_eq!(read(&mut server, &old), "the first version mentions saffron");

    let size = || {
        std::fs::metadata(world.only_store().join("context.db"))
            .unwrap()
            .len()
    };
    let large = text::log(400_000);
    server.index("large", &large);
    server.finish().expect("an end");
    let before = size();
    let mut server = Mcp::start(&world, AGENT);
    server.index("large", &large).has("unchanged");
    server.finish().expect("an end");
    assert!(
        size() < before + 100_000,
        "stored twice: {before} then {}",
        size()
    );
}

// IX-6
#[test]
fn reserved_labels_are_renamed() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    for label in ["decision", "prompt"] {
        server.index(label, &format!("a user text about {label} mangroves"));
        server
            .search(&format!("{label} mangroves"))
            .has(&format!("{label} (user)"));
        let reserved = server.call("ctx_search", json!({"queries": ["mangroves"], "source": label}));
        reserved.lacks("a user text");
    }
}

// SE-1, SE-2, CS-6
#[test]
fn scopes_and_the_order_of_sessions_and_worktrees() {
    let world = World::new();
    let tree = world.worktree("side");
    let store = |session: &str, dir: &std::path::Path, name: &str| {
        let mut s = Session::new(&world, AGENT, session).at(dir);
        let line = format!("the osprey nests near {name}\n");
        s.after(Tool::shell(format!("make {name}")), line + &text::log(6_000));
    };
    store("other-session", &world.project, "birch-hill");
    store("other-tree", &tree, "stone-mill");
    let mut session = Session::new(&world, AGENT, "mine");
    session.fire(&Event::Start(Source::Startup));
    session.say("where are the birds");
    let line = "the osprey nests near glass-lake\n".to_owned();
    session.after(Tool::shell("make glass-lake"), line + &text::log(6_000));
    let mut search = |scope: &str| {
        session
            .call(
                "ctx_search",
                &json!({"queries": ["osprey nests"], "scope": scope}),
            )
            .ok()
            .text()
    };
    let project = search("project");
    in_order(
        &project,
        &["near glass-lake", "near birch-hill", "near stone-mill"],
    );
    let worktree = search("worktree");
    in_order(&worktree, &["near glass-lake", "near birch-hill"]);
    assert!(!worktree.contains("near stone-mill"), "{worktree}");
    let own = search("session");
    assert!(
        own.contains("near glass-lake") && !own.contains("near birch-hill"),
        "{own}"
    );
}

// SE-2
#[test]
fn a_title_weighs_more_than_a_body_and_stems_match() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let doc = "# Guide\n\n## Cooking\n\nA baker sometimes talks about sailing on a lake, for a while, after baking bread.\n\n\
               ## Sailing\n\nRaise the mast, then trim the sheets and watch the wind.\n";
    server.index("guide", doc);
    in_order(
        &server.search("sailing").text(),
        &["Raise the mast", "A baker sometimes"],
    );
    server.index("stems", "The parser was rewriting configurations.");
    server
        .search("rewrite configuration")
        .has("The parser was rewriting");
}

// SE-3
#[test]
fn substrings_and_typos_still_find_the_text() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index(
        "code",
        "fn load_invoice_template() reads src/billing/invoice_template.rs\nauthentication uses tokens\n",
    );
    server.search("invoice_templ").has("load_invoice_template");
    server
        .search("billing/invoice")
        .has("src/billing/invoice_template.rs");
    let fixed = server.search("authentiction");
    fixed.has("authentication uses tokens").has("authentiction");
    let nothing = server.call("ctx_search", json!({"queries": ["xylophone"]})).ok();
    nothing.lacks("authentication uses tokens");
}

// SE-4
#[test]
fn snippets_are_short_centred_and_whole() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let side = "漢字🦀é ".repeat(130);
    server.index("wide", &format!("{side} marker-word {side}"));
    let text = server.search("marker-word").text();
    assert!(
        text.contains("marker-word") && !text.contains('\u{fffd}'),
        "{text}"
    );
    assert!(
        text.len() < 800 + 600,
        "a snippet of at most 800 B and its frame, not {} B",
        text.len()
    );
    let fenced = format!(
        "# A\n\n{}\n\n```sh\nset -e\nrun-the-crane --fast\nexit 0\n```\n\n{}",
        "pad ".repeat(150),
        "pad ".repeat(150)
    );
    server.index("fence", &fenced);
    server
        .search("crane")
        .has("```sh\nset -e\nrun-the-crane --fast\nexit 0\n```");
}

// SE-5
#[test]
fn replies_name_sources_and_the_next_call() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    for i in 0..14 {
        server.index(
            &format!("report-{i:02}"),
            &format!("gull sighting number {i} on the pier"),
        );
    }
    let text = server.search("gull sighting").text();
    assert_eq!(text.matches("gull sighting number").count(), 5, "{text}");
    assert!(text.contains("report-"), "{text}");
    let more = text
        .lines()
        .find(|l| l.contains("More:"))
        .unwrap_or_else(|| panic!("no More: {text}"));
    assert!(more.contains("ctx_search"), "{more}");

    // Following the offset gives every row once.
    let mut seen = BTreeSet::new();
    for offset in [0, 5, 10] {
        let page = ask(
            &mut server,
            json!({"queries": ["gull sighting"], "offset": offset}),
        );
        for i in 0..14 {
            if page.contains(&format!("number {i} on")) {
                assert!(seen.insert(i), "row {i} came twice");
            }
        }
    }
    assert_eq!(seen.len(), 14);

    let both = ask(
        &mut server,
        json!({"queries": ["sighting number 3", "gull number 3"]}),
    );
    assert_eq!(
        both.matches("sighting number 3 on").count(),
        1,
        "a hit of two queries is shown once: {both}"
    );
}

// SE-6
#[test]
fn no_hits_say_what_was_searched() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("a", "first text about ferns");
    server.index("b", "second text about moss");
    let none = server.search("zeppelin");
    none.has("worktree").has("2");
    let named = ask(&mut server, json!({"queries": ["zeppelin"], "source": "a"}));
    assert!(named.contains("first text about ferns"), "{named}");
    server
        .call("ctx_search", json!({"queries": ["x"], "source": "no such label"}))
        .has("no such label");
}

/// The value of `after` in the `More:` line.
fn cursor(text: &str) -> Option<String> {
    let more = text.lines().find(|l| l.contains("More:"))?;
    let rest = more.split_once("after")?.1;
    let value: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    Some(value.trim_end_matches('.').to_owned())
}

// SE-7
#[test]
fn the_timeline_is_ordered_and_complete() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "time");
    for i in 0..40 {
        session.say(&format!(
            "numbered request <{i:02}> {}",
            "with some words ".repeat(20)
        ));
    }
    let server = session.server();
    server.index("late", "indexed after the requests <40>");
    let mut seen = Vec::new();
    let mut args = json!({"queries": [], "sort": "timeline"});
    for _ in 0..60 {
        let text = server.call("ctx_search", args.clone()).ok().text();
        for i in 0..=40 {
            if text.contains(&format!("<{i:02}>")) {
                seen.push(i);
            }
        }
        let Some(after) = cursor(&text) else { break };
        args["after"] = after.parse::<u64>().map_or_else(|_| json!(after), |ms| json!(ms));
    }
    assert_eq!(
        seen,
        (0..=40).collect::<Vec<_>>(),
        "oldest first, none lost and none repeated"
    );
    let filtered = ask(server, json!({"queries": ["<17>"], "sort": "timeline"}));
    assert!(filtered.contains("<17>"), "{filtered}");
}

// SE-7
#[test]
fn the_timeline_includes_the_agents_memory_files() {
    let world = World::new();
    let slug = world.project.to_str().unwrap().replace(['/', '.'], "-");
    world.home_file(
        &format!(".claude/projects/{slug}/memory/travel.md"),
        "# Travel\n\nLieblingsstadt: Zürich\n",
    );
    let mut server = Mcp::start(&world, AGENT);
    server.index("a", "another text");
    let text = ask(&mut server, json!({"queries": ["Zürich"], "sort": "timeline"}));
    assert!(text.contains("Lieblingsstadt: Zürich"), "{text}");
}

// SE-7: a rule may name the link or the file behind it
#[test]
fn the_rules_of_the_user_hold_for_memory_files_behind_links() {
    let world = World::new();
    let slug = world.project.to_str().unwrap().replace(['/', '.'], "-");
    let dir = format!(".claude/projects/{slug}/memory");
    world.home_file(&format!("{dir}/own.md"), "# The open note\n");
    for name in ["by-link", "by-target"] {
        let real = world.home_file(&format!("notes/{name}.md"), format!("# The note {name}\n"));
        std::os::unix::fs::symlink(real, world.home.join(&dir).join(format!("{name}.md"))).unwrap();
    }
    let timeline = || {
        let mut server = Mcp::start(&world, AGENT);
        ask(&mut server, json!({"queries": ["note"], "sort": "timeline"}))
    };
    assert_eq!(timeline().matches("# The note").count(), 2);
    let rules = json!({"permissions": {"deny": [
        format!("Read(~/{dir}/by-link.md)"), "Read(~/notes/by-target.md)",
    ]}});
    world.home_file(".claude/settings.json", rules.to_string());
    let text = timeline();
    assert!(
        text.contains("The open note") && !text.contains("The note"),
        "{text}"
    );
}

// SE-8
#[test]
fn paging_arguments_belong_to_their_order() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.index("a", "some text");
    for args in [
        json!({"queries": [], "sort": "timeline", "offset": 5}),
        json!({"queries": ["text"], "sort": "relevance", "after": 5}),
        json!({"queries": ["text"], "after": 5}),
        json!({"queries": ["text"], "offset": -1}),
        json!({"queries": [], "offset": -1}),
        json!({"queries": [], "sort": "timeline", "after": -1}),
        json!({"queries": ["text"], "limit": -3}),
    ] {
        let reply = server.call("ctx_search", args.clone());
        assert!(
            reply.error().contains(if args.get("limit").is_some() {
                "UNKNOWN_FIELD"
            } else {
                "INVALID_ARGS"
            }),
            "{args}"
        );
    }
    server
        .call("ctx_search", json!({"queries": ["text"], "offset": 0}))
        .ok()
        .has("some text");
    server
        .call(
            "ctx_search",
            json!({"queries": [], "sort": "timeline", "after": 0}),
        )
        .ok()
        .has("some text");
}

// SE-9
#[test]
fn prompts_can_be_searched_alone() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "p");
    session.say("please paint the fence green");
    session.server().index("fence", "a fence is not a prompt");
    let text = ask(
        session.server(),
        json!({"queries": ["fence"], "source": "prompt"}),
    );
    assert!(
        text.contains("paint the fence green") && !text.contains("is not a prompt"),
        "{text}"
    );
}

// SE-10
#[test]
fn an_ordered_read_is_byte_exact() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let texts = [
        "漢字かな🦀 é\r\n\ttabs \u{200b} and  spaces  \n\n".repeat(900),
        text::log(16_384 * 2),
        "no newline at the end".to_owned(),
        "\n\n  leading and trailing \n\n".to_owned(),
        "x".repeat(50_000),
    ];
    for (i, text) in texts.iter().enumerate() {
        let label = format!("text {i}");
        server.index(&label, text);
        assert_eq!(server.read(&label, text.len()), *text, "{label}");
    }
    let past = server.call(
        "ctx_search",
        json!({"queries": [""], "source": "text 2", "offset": 9_999}),
    );
    assert!(
        past.is_error || past.blocks.get(1).is_none_or(String::is_empty),
        "{:?}",
        past.blocks
    );
}

// SE-11
#[test]
fn words_of_many_scripts_are_found() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    for (label, text, query) in [
        ("fr", "La météo prévoit une éclaircie", "éclaircie"),
        ("de", "Die Straße führt über die Brücke", "Brücke"),
        ("vi", "Thời tiết hôm nay đẹp", "tiết"),
        ("ru", "Сервер перезапускается каждую ночь", "перезапускается"),
        ("zh", "我们需要修复登录错误然后发布", "登录"),
        ("ja", "本番環境の設定を確認してください", "設定"),
        ("ko", "데이터베이스 연결이 끊어졌습니다", "연결"),
        ("el", "Η ρύθμιση αποθηκεύτηκε", "ρύθμιση"),
    ] {
        server.index(label, text);
        server.search(query).has(text);
    }
    server.search("eclaircie").has("éclaircie");
}

/// Questions about texts that share many words. Written for this suite.
const NOTES: [(&str, &str, &str); 12] = [
    (
        "deploy",
        "We ship on Tuesday mornings because the support desk is fully staffed then.",
        "which day do we ship",
    ),
    (
        "rate limits",
        "The gateway drops callers above 400 calls each minute and answers with status 429.",
        "gateway 429 calls per minute",
    ),
    (
        "colour",
        "Buttons use teal 600. Links use teal 700 to pass the contrast check.",
        "teal contrast links",
    ),
    (
        "backup",
        "Snapshots of the ledger go to cold storage nightly and stay for 35 days.",
        "how long do ledger snapshots stay",
    ),
    (
        "flaky",
        "test_export_csv failed because the runner had no Norwegian locale.",
        "test_export_csv locale",
    ),
    (
        "login",
        "Session cookies expire after twelve hours, refresh tokens after ninety days.",
        "refresh tokens expire",
    ),
    (
        "migration",
        "Column customer_ref became nullable in schema 48.",
        "customer_ref nullable",
    ),
    (
        "queue",
        "Workers take jobs oldest first and give up after five attempts.",
        "worker attempts give up",
    ),
    (
        "parser",
        "Error E0308 came from a missing borrow in src/lexer/token.rs.",
        "E0308 token.rs",
    ),
    (
        "billing",
        "Invoices round half up, credits round half down.",
        "rounding of invoices",
    ),
    (
        "search",
        "The index keeps stop words since short queries need them.",
        "index stop words",
    ),
    (
        "hosting",
        "The staging machine lives in Falkenstein and has no public address.",
        "staging machine public address",
    ),
];

// SE-2, SE-3: ten of twelve in the first hit, all in the first five
#[test]
fn a_small_question_set_finds_its_answers() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    for (label, text, _) in NOTES {
        server.index(label, text);
    }
    server.index("noise", &text::log(300_000));
    let (mut first, mut missing) = (0, Vec::new());
    for (_, text, question) in NOTES {
        let reply = server.search(question).text();
        match reply.find(text) {
            None => missing.push(question),
            Some(at) => {
                let others = NOTES.iter().filter_map(|(_, t, _)| reply.find(t)).min().unwrap();
                first += usize::from(at == others);
            }
        }
    }
    assert!(missing.is_empty(), "not found: {missing:?}");
    assert!(first >= 10, "only {first} of 12 answers come first");
}

// IX-2, SE-12: one long line and a large text stay usable
#[test]
fn large_and_odd_texts_are_indexed() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let line = format!(
        "{} needle-in-a-line {}",
        "a b c d ".repeat(20_000),
        "e f g h ".repeat(20_000)
    );
    server.index("one line", &line);
    server.search("needle-in-a-line").has("needle-in-a-line");
    // Above TRIGRAM_MAX: words are still found.
    world.file(
        "huge.log",
        text::log_with(9 * 1024 * 1024, "the heron lands at noon"),
    );
    server.call("ctx_index", json!({"path": "huge.log"})).ok();
    server.search("heron lands").has("the heron lands at noon");
    server
        .call("ctx_index", json!({"content": " ", "source": "empty"}))
        .error_code("INVALID_ARGS");
    assert!(server.finish().is_some(), "the server ends after large texts");
}
