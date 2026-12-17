//! A trivial stand-in for both sides: one hook command and one MCP server over a file of JSON lines. It exists to test
//! this harness and the search metrics. It is not a model of either program and its times mean nothing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, Read, Write as _};
use std::path::PathBuf;

use serde_json::{Value, json};

const HITS: usize = 5;

fn store_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("CONTEXT_MODE_RS_HOME").ok_or("CONTEXT_MODE_RS_HOME is not set")?;
    fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    Ok(PathBuf::from(home).join("fake.jsonl"))
}

fn append(label: &str, text: &str) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store_path()?)
        .map_err(|e| e.to_string())?;
    let line = format!("{}\n", json!([label, text]));
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())
}

pub fn hook() -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let event: Value = serde_json::from_str(&input).map_err(|e| e.to_string())?;
    let text = |pointer: &str| event.pointer(pointer).and_then(Value::as_str).unwrap_or("");
    let out = text("/tool_response/stdout");
    let reply = if text("/tool_name") == "WebFetch" {
        json!({"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "use ctx_index"})
    } else if out.len() > 4_096 {
        let label = text("/tool_input/command");
        append(label, out)?;
        json!({"hookEventName": "PostToolUse", "updatedToolOutput": {"stdout": "stored, use ctx_search", "stderr": ""}})
    } else {
        return Ok(());
    };
    println!("{}", json!({"hookSpecificOutput": reply}));
    Ok(())
}

pub fn server() -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let message: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message.get("method").and_then(Value::as_str) {
            Some("initialize") => json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}),
            Some("tools/list") => json!({"tools": [{"name": "ctx_index"}, {"name": "ctx_search"}]}),
            _ => {
                let (text, is_error) = match call(message.get("params").unwrap_or(&Value::Null)) {
                    Ok(text) => (text, false),
                    Err(text) => (text, true),
                };
                json!({"content": [{"type": "text", "text": text}], "isError": is_error})
            }
        };
        writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn call(params: &Value) -> Result<String, String> {
    let argument = |name: &str| params.get("arguments").and_then(|a| a.get(name));
    let string = |name: &str| argument(name).and_then(Value::as_str);
    match params.get("name").and_then(Value::as_str) {
        Some("ctx_index") => {
            let text = match (string("content"), string("path")) {
                (Some(content), _) => content.to_owned(),
                (None, Some(path)) => fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
                _ => return Err("INVALID_ARGS: give path or content".into()),
            };
            append(string("source").unwrap_or("unnamed"), &text)?;
            Ok(format!("Indexed {} chunk(s)", text.matches("\n## ").count() + 1))
        }
        Some("ctx_search") => {
            let query = argument("queries").and_then(|q| q.get(0)?.as_str()).unwrap_or("");
            let offset = argument("offset").and_then(Value::as_u64).unwrap_or(0);
            search(query, usize::try_from(offset).unwrap_or(0))
        }
        Some("ctx_execute") => Ok("exit 0 · 0 B · sandbox fake".into()),
        other => Err(format!("unknown tool {other:?}")),
    }
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Sum of 1 / (documents with the word) over the query words that a document contains.
fn search(query: &str, offset: usize) -> Result<String, String> {
    let stored = fs::read_to_string(store_path()?).unwrap_or_default();
    let documents: Vec<(String, String)> = stored
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let mut scores: BTreeMap<usize, f64> = BTreeMap::new();
    let wanted = words(query);
    for word in &wanted {
        let holders: Vec<usize> = documents
            .iter()
            .enumerate()
            .filter(|(_, (_, text))| text.to_lowercase().contains(word.as_str()))
            .map(|(i, _)| i)
            .collect();
        let weight = 1.0 / f64::from(u32::try_from(holders.len()).unwrap_or(u32::MAX).max(1));
        for holder in holders {
            *scores.entry(holder).or_default() += weight;
        }
    }
    let mut ranked: Vec<(usize, f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = format!("Query \"{query}\":\n");
    for (at, _) in ranked.into_iter().skip(offset).take(HITS) {
        let Some((label, text)) = documents.get(at) else {
            continue;
        };
        let line = text
            .lines()
            .find(|l| wanted.iter().any(|w| l.to_lowercase().contains(w.as_str())))
            .unwrap_or("");
        let _ = writeln!(out, "{label}: {line}");
    }
    Ok(out)
}
