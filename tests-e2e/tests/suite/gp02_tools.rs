//! GP2: the MCP surface and the nine tools.

use serde_json::{Value, json};
use tests_e2e::doctor::{self, Status};
use tests_e2e::mcp::{LEGACY, STATELESS, TOOLS};
use tests_e2e::proc::PATIENCE;
use tests_e2e::world::write;
use tests_e2e::{Mcp, World};

const AGENT: &str = "claude-code";

#[track_caller]
fn tools(server: &mut Mcp) -> Vec<Value> {
    server.request("tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .clone()
}

#[track_caller]
fn tool(server: &mut Mcp, name: &str) -> Value {
    tools(server)
        .into_iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

// MC-3
#[test]
fn the_tool_list_has_nine_tools_in_order_and_stable_bytes() {
    let world = World::new();
    let mut first = Mcp::start(&world, AGENT);
    let names: Vec<String> = tools(&mut first)
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, TOOLS);

    let raw = |server: &mut Mcp| {
        let id = server.send("tools/list", json!({}));
        server.wait(id);
        server
            .wire
            .log
            .last()
            .unwrap()
            .replace(&format!("\"id\":{id}"), "\"id\":0")
    };
    let one = raw(&mut first);
    first
        .call("ctx_index", json!({"content": "x", "source": "x"}))
        .ok();
    assert_eq!(one, raw(&mut first), "the list changed after a call");
    assert_eq!(
        one,
        raw(&mut Mcp::start(&world, AGENT)),
        "the list differs between servers"
    );
}

// MC-2
#[test]
fn every_protocol_version_gets_the_same_instructions_and_tools() {
    let world = World::new();
    let mut seen: Vec<(Value, Vec<Value>)> = Vec::new();
    for version in LEGACY {
        let mut server = Mcp::spawn(world.server(AGENT, &world.project));
        let result = server.initialize(version);
        assert_eq!(result["protocolVersion"], version);
        assert_eq!(result["serverInfo"]["name"], "context-mode-rs");
        assert!(result["capabilities"]["tools"].is_object(), "{result}");
        seen.push((result["instructions"].clone(), tools(&mut server)));
    }
    let mut server = Mcp::spawn(world.server(AGENT, &world.project));
    let result = server.discover();
    seen.push((result["instructions"].clone(), tools(&mut server)));
    assert!(
        seen[0].0.as_str().is_some_and(|i| !i.is_empty()),
        "no instructions"
    );
    for other in &seen[1..] {
        assert_eq!(seen[0], *other);
    }
}

// MC-2
#[test]
fn stateless_results_carry_the_new_fields() {
    let world = World::new();
    let mut server = Mcp::spawn(world.server(AGENT, &world.project));
    let found = server.discover();
    assert!(
        found["supportedVersions"]
            .as_array()
            .unwrap()
            .contains(&json!(STATELESS)),
        "{found}"
    );
    let list = server.request("tools/list", json!({}));
    for cacheable in [&found, &list] {
        assert!(cacheable["resultType"].is_string(), "{cacheable}");
        assert!(cacheable["ttlMs"].as_u64().is_some(), "{cacheable}");
        assert!(cacheable["cacheScope"].is_string(), "{cacheable}");
    }
    let call = server.request("tools/call", json!({"name": "ctx_stats", "arguments": {}}));
    assert!(call["resultType"].is_string(), "{call}");
}

// MC-2
#[test]
fn a_stateless_client_needs_no_discovery() {
    let world = World::new();
    let mut server = Mcp::spawn(world.server(AGENT, &world.project));
    let meta = json!({"io.modelcontextprotocol/protocolVersion": STATELESS, "io.modelcontextprotocol/clientCapabilities": {}});
    let result = server.request(
        "tools/call",
        json!({"name": "ctx_stats", "arguments": {}, "_meta": meta}),
    );
    assert_ne!(result["isError"], true, "{result}");
}

// MC-2
#[test]
fn an_unknown_version_is_answered_with_a_known_one() {
    let world = World::new();
    let mut server = Mcp::spawn(world.server(AGENT, &world.project));
    let result = server.initialize("1999-01-01");
    let version = result["protocolVersion"].as_str().unwrap();
    assert!(LEGACY.contains(&version), "{version}");
}

// MC-4
#[test]
fn the_prompt_surface_stays_small() {
    let world = World::new();
    let mut server = Mcp::spawn(world.server(AGENT, &world.project));
    let instructions = server.initialize(LEGACY[3])["instructions"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        instructions.chars().count() <= 2_048,
        "{}",
        instructions.chars().count()
    );
    let first = instructions.lines().next().unwrap().trim();
    assert!(
        first.len() > 20 && first.ends_with('.'),
        "the first line must stand alone: {first}"
    );

    let mut total = 0;
    for tool in tools(&mut server) {
        let text = tool["description"].as_str().unwrap();
        assert!(
            !text.is_empty() && text.chars().count() <= 1_024,
            "{}",
            tool["name"]
        );
        total += text.chars().count() + tool["inputSchema"].to_string().chars().count();
        for prefixed in ["mcp__", "mcp_context", "@context"] {
            assert!(!text.contains(prefixed), "bare names only: {text}");
        }
    }
    assert!(total <= 8_000, "{total} characters");
    assert!(!instructions.contains("mcp__"), "{instructions}");
}

// MC-5c: Codex runs a tool without a question only when the hints promise that it does no harm
#[test]
fn the_hints_of_runs_follow_the_users_config() {
    for (config, destructive, open) in [
        ("", false, false),
        ("[sandbox]\nallow_write = true\n", true, false),
        ("[sandbox]\nallow_network = true\n", false, true),
        ("[sandbox]\nallow_unconfined = true\n", true, true),
    ] {
        let world = World::new();
        world.config(config);
        let mut server = Mcp::start(&world, AGENT);
        for tool in tools(&mut server).iter().take(2) {
            let hints = &tool["annotations"];
            assert_eq!(hints["destructiveHint"], destructive, "{config}: {tool}");
            assert_eq!(hints["openWorldHint"], open, "{config}: {tool}");
        }
    }
}

// MC-5, MC-5b
#[test]
fn annotations_say_what_a_tool_may_do() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    for tool in tools(&mut server) {
        let name = tool["name"].as_str().unwrap();
        let read_only = ["ctx_search", "ctx_resume", "ctx_stats", "ctx_doctor"].contains(&name);
        let destructive = ["ctx_purge", "ctx_upgrade"].contains(&name);
        assert_eq!(tool["annotations"]["readOnlyHint"] == true, read_only, "{name}");
        assert_eq!(
            tool["annotations"]["destructiveHint"] == true,
            destructive,
            "{name}"
        );
        assert_eq!(
            tool["_meta"]["anthropic/alwaysLoad"] == true,
            name == "ctx_execute",
            "{name}"
        );
    }
}

// Section 4: the arguments of each tool
#[test]
fn schemas_name_exactly_the_specified_arguments() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let expected = [
        (
            "ctx_execute",
            "background code file intent language network source summary timeoutMs write",
        ),
        ("ctx_batch", "commands network queries write"),
        ("ctx_index", "content path source url"),
        ("ctx_search", "after offset queries scope sort source"),
        ("ctx_resume", "offset seq session"),
        ("ctx_stats", ""),
        ("ctx_doctor", ""),
        ("ctx_upgrade", "confirmDelete mode"),
        ("ctx_purge", "project session source"),
    ];
    for (name, fields) in expected {
        let schema = &tool(&mut server, name)["inputSchema"];
        assert_eq!(schema["type"], "object", "{name}");
        let mut found: Vec<&str> = schema["properties"]
            .as_object()
            .map(|p| p.keys().map(String::as_str).collect())
            .unwrap_or_default();
        found.sort_unstable();
        assert_eq!(found.join(" "), fields, "{name}");
    }
    let execute = tool(&mut server, "ctx_execute");
    let mut required: Vec<&str> = execute["inputSchema"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    required.sort_unstable();
    assert_eq!(required, ["code", "language"]);
    // A model must see that the unit is milliseconds and how large the value may be.
    assert_eq!(
        execute["inputSchema"]["properties"]["timeoutMs"]["maximum"],
        600_000
    );
}

// MC-6
#[test]
fn unknown_arguments_are_rejected_by_name() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let calls = [
        (
            "ctx_execute",
            json!({"language": "shell", "code": "true", "cwd": "/"}),
        ),
        (
            "ctx_batch",
            json!({"commands": ["true"], "queries": [], "cwd": "/"}),
        ),
        ("ctx_index", json!({"content": "x", "source": "x", "cwd": "/"})),
        ("ctx_search", json!({"queries": ["x"], "cwd": "/"})),
        ("ctx_resume", json!({"cwd": "/"})),
        ("ctx_stats", json!({"cwd": "/"})),
        ("ctx_doctor", json!({"cwd": "/"})),
        ("ctx_upgrade", json!({"cwd": "/"})),
        ("ctx_purge", json!({"project": true, "cwd": "/"})),
    ];
    for (tool, args) in calls {
        let text = server.call(tool, args).error_code("UNKNOWN_FIELD");
        assert!(text.contains("cwd"), "{tool}: {text}");
    }
}

// MC-6
#[test]
fn wrong_arguments_are_one_line_with_a_code() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let calls = [
        ("ctx_execute", json!({"language": "shell"})),
        ("ctx_execute", json!({"language": "shell", "code": 7})),
        ("ctx_execute", json!({"language": "cobol", "code": "x"})),
        (
            "ctx_execute",
            json!({"language": "shell", "code": "true", "timeoutMs": 600_001}),
        ),
        (
            "ctx_execute",
            json!({"language": "shell", "code": "true", "timeoutMs": -1}),
        ),
        ("ctx_batch", json!({"commands": "true", "queries": []})),
        ("ctx_index", json!({})),
        ("ctx_index", json!({"content": "x", "path": "y"})),
        ("ctx_search", json!({"queries": "one"})),
        ("ctx_search", json!({"queries": ["x"], "scope": "galaxy"})),
        ("ctx_search", json!({"queries": ["x"], "sort": "random"})),
        ("ctx_resume", json!({"seq": "twelve"})),
        ("ctx_purge", json!({})),
        ("ctx_purge", json!({"project": true, "source": "x"})),
    ];
    for (tool, args) in calls {
        let reply = server.call(tool, args.clone());
        assert!(reply.is_error, "{tool} accepted {args}");
        reply.error_code("INVALID_ARGS");
    }
    // The server is still well.
    server.call("ctx_stats", json!({})).ok();
}

// MC-6
#[test]
fn an_unknown_tool_is_an_error_and_not_the_end() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let id = server.begin("ctx_imaginary", json!({}));
    let message = server.wait(id);
    assert!(
        message["error"].is_object() || message["result"]["isError"] == true,
        "{message}"
    );
    assert!(message.to_string().contains("ctx_imaginary"), "{message}");
    server.call("ctx_stats", json!({})).ok();
}

// MC-8
#[test]
fn the_agent_comes_from_the_flag_and_not_from_the_client() {
    let world = World::new();
    let mut server = Mcp::spawn(world.server("codex", &world.project));
    server.initialize_as(LEGACY[2], "claude-code");
    let text = server.call("ctx_doctor", json!({})).ok().text().to_lowercase();
    assert!(text.contains("codex"), "{text}");
    assert!(!text.contains(".claude/settings.json"), "{text}");
}

// MC-1
#[test]
fn every_output_line_is_one_message() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server
        .shell("printf 'one\\ntwo\\n\\n{\"jsonrpc\":\"2.0\"}\\n'")
        .ok()
        .has("two");
    server.shell("echo to stderr >&2; echo to stdout").ok();
    // The client panics on any line that is not JSON.
    for line in &server.wire.log {
        let message: Value = serde_json::from_str(line).unwrap();
        assert_eq!(message["jsonrpc"], "2.0", "{line}");
    }
}

// MC-1
#[test]
fn broken_input_does_not_stop_the_server() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server
        .wire
        .send_bytes(b"this is not json\n\n\xff\xfe\n{\"jsonrpc\":\n[]\n42\n");
    server.notify("notifications/unheard-of", json!({}));
    let id = server.send("no/such/method", json!({}));
    let message = server.wait(id);
    assert_eq!(message["error"]["code"], -32601, "{message}");
    server.call("ctx_stats", json!({})).ok();
    // Errors about unreadable lines, if there are any, have no id to belong to.
    while let Some(stray) = server
        .wire
        .receive(std::time::Duration::from_millis(50), |_| true)
    {
        assert!(stray["id"].is_null() && stray["error"].is_object(), "{stray}");
    }
}

// MC-1
#[test]
fn a_message_may_arrive_in_pieces() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let line = json!({
        "jsonrpc": "2.0", "id": "piece", "method": "tools/call",
        "params": {"name": "ctx_index", "arguments": {"content": "größe 尺寸 размер", "source": "pieces"}},
    })
    .to_string()
        + "\r\n";
    // The borders fall inside multi-byte characters as well.
    for piece in line.as_bytes().chunks(7) {
        server.wire.send_bytes(piece);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let message = server
        .wire
        .receive(PATIENCE, |m| m["id"] == "piece")
        .expect("a reply with the text id");
    assert_ne!(message["result"]["isError"], true, "{message}");
    server.search("尺寸").has("pieces");
}

// MC-1
#[test]
fn requests_of_one_server_run_side_by_side() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let slow = server.begin(
        "ctx_execute",
        json!({"language": "shell", "code": "sleep 3; echo slow"}),
    );
    let fast = server.begin("ctx_stats", json!({}));
    server.wait(fast);
    assert!(
        !server.wire.log.iter().any(|l| l.contains("slow")),
        "the fast call waited for the slow one"
    );
    server.end(slow, PATIENCE).unwrap().ok().has("slow");
}

// Section 4, every tool once
#[test]
fn each_tool_answers_a_simple_call() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    server.shell("echo hello").ok().has("hello");
    let batch = json!({"commands": ["echo apple", "echo pear"], "queries": ["apple"]});
    server.call("ctx_batch", batch).ok().has("apple");
    server.index("note", "the lighthouse keeper").has("note");
    server.search("lighthouse").has("note");
    for (tool, args) in [
        ("ctx_resume", json!({"session": "quiet"})),
        ("ctx_stats", json!({})),
        ("ctx_doctor", json!({})),
        ("ctx_purge", json!({"project": true})),
    ] {
        let reply = server.call(tool, args).ok();
        assert!(reply.bytes() > 0 && reply.bytes() <= 16_384, "{tool}");
    }
}

// MC-9
#[test]
fn a_store_that_cannot_open_is_explained_by_the_doctor() {
    let world = World::new();
    write(&world.data.join("projects"), "a file where a directory belongs");
    let mut server = Mcp::start(&world, AGENT);
    assert_eq!(tools(&mut server).len(), 9);
    server.call("ctx_search", json!({"queries": ["x"]})).error();
    let report = doctor::report(&mut server);
    assert!(report.count(Status::Fail) >= 1, "{}", report.text);
    assert!(
        report.text.contains("projects"),
        "the cause names the path: {}",
        report.text
    );
}
