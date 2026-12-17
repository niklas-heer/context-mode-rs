//! What the model reads before its first call: MC-3 to MC-5b.

use cm_core::consts::TOOLS;
use cm_mcp::tool_list;

fn instructions() -> String {
    let world = crate::common::World::new();
    let mut client = world.serve();
    client.request(1, "initialize", serde_json::json!({}));
    client.reply(1)["result"]["instructions"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Run with `UPDATE_GOLDEN=1` after an intended change, and read the diff.
fn golden(name: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap();
    assert_eq!(actual, expected, "{name} changed. Clients cache these bytes");
}

#[test]
fn mc_3_the_bytes_of_the_list_and_the_instructions_are_fixed() {
    golden(
        "tools.json",
        &(serde_json::to_string_pretty(&tool_list()).unwrap() + "\n"),
    );
    golden("instructions.txt", &(instructions() + "\n"));
    let names: Vec<_> = tool_list()
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, TOOLS);
}

#[test]
fn mc_4_texts_stay_within_their_limits() {
    let text = instructions();
    assert!(text.chars().count() <= 2_048, "{}", text.chars().count());
    let mut total = 0;
    for tool in tool_list().as_array().unwrap() {
        let description = tool["description"].as_str().unwrap();
        assert!(description.chars().count() <= 1_024, "{}", tool["name"]);
        total += description.chars().count() + tool["inputSchema"].to_string().chars().count();
        for shout in ["MUST", "NEVER", "ALWAYS", "IMPORTANT", "CRITICAL", "!"] {
            assert!(!description.contains(shout), "{}: {shout}", tool["name"]);
            assert!(!text.contains(shout), "{shout}");
        }
        assert!(!tool.to_string().contains("mcp__"), "bare names only");
    }
    assert!(total <= 8_000, "{total}");
    assert!(!text.contains("mcp__"));
    let first = text.lines().next().unwrap();
    assert!(first.ends_with('.') && text.lines().nth(1) == Some(""), "{first}");
}

#[test]
fn mc_5_hints_and_schemas() {
    for tool in tool_list().as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let hints = &tool["annotations"];
        let read_only = ["ctx_search", "ctx_resume", "ctx_stats", "ctx_doctor"].contains(&name);
        assert_eq!(hints["readOnlyHint"], read_only, "{name}");
        let destructive = ["ctx_purge", "ctx_upgrade"].contains(&name);
        assert_eq!(hints["destructiveHint"] == true, destructive, "{name}");
        let pinned = tool["_meta"]["anthropic/alwaysLoad"] == true;
        assert_eq!(pinned, name == "ctx_execute");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false, "{name}");
        for required in schema["required"].as_array().unwrap() {
            assert!(schema["properties"].get(required.as_str().unwrap()).is_some());
        }
        for (field, property) in schema["properties"].as_object().unwrap() {
            let words = property["description"].as_str().unwrap_or_default();
            assert!(words.len() <= 100, "{name}.{field}");
        }
    }
}
