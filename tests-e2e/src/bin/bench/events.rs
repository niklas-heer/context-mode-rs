//! Hook events and texts, made from a seed. Every side gets the same bytes.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use crate::rng::Rng;

const VERBS: [&str; 12] = [
    "compiling",
    "linking",
    "checking",
    "copying",
    "packing",
    "fetching",
    "resolving",
    "writing",
    "testing",
    "skipping",
    "signing",
    "uploading",
];
const PARTS: [&str; 16] = [
    "parser",
    "router",
    "ledger",
    "widget",
    "schema",
    "cursor",
    "bundle",
    "socket",
    "thumbnail",
    "invoice",
    "session",
    "palette",
    "gateway",
    "reporter",
    "scheduler",
    "importer",
];
const NOTES: [&str; 10] = [
    "done",
    "cached",
    "up to date",
    "warning: unused variable",
    "retrying after a timeout",
    "1 file changed",
    "took longer than usual",
    "no changes",
    "finished without errors",
    "deprecated option ignored",
];

/// Build output of about `bytes` bytes. The second to last line has `needle` and, right after it, `proof`.
pub fn build_log(rng: &mut Rng, bytes: usize, needle: &str, proof: &str) -> String {
    let mut out = String::with_capacity(bytes + 200);
    let mut step = 0_u32;
    while out.len() + 120 < bytes {
        step += 1;
        let part = rng.pick(&PARTS);
        let _ = writeln!(
            out,
            "[{step:>6}] {} src/{part}/{}_{:03x}.rs ({} ms) {}",
            rng.pick(&VERBS),
            rng.pick(&PARTS),
            rng.below(4096),
            rng.below(900),
            rng.pick(&NOTES),
        );
    }
    let _ = writeln!(out, "result {needle} {proof}");
    out.push_str("build finished\n");
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Allow,
    Deny,
    After(usize),
}

impl Work {
    pub const ALL: [Self; 5] = [
        Self::Allow,
        Self::Deny,
        Self::After(8 * 1024),
        Self::After(64 * 1024),
        Self::After(1024 * 1024),
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Allow => "before tool, allow",
            Self::Deny => "before tool, deny",
            Self::After(8_192) => "after tool, 8 KiB",
            Self::After(65_536) => "after tool, 64 KiB",
            Self::After(_) => "after tool, 1 MiB",
        }
    }
}

/// Event in the form that Claude Code documents for its hooks. `run` makes each one unique.
pub fn event(work: Work, run: &str, rng: &mut Rng, project: &Path) -> Value {
    let mut event = json!({
        "session_id": "7f0c2a52-6f5e-4a57-9a53-0d2f4b8e1c11",
        "transcript_path": project.join("../transcript.jsonl"),
        "cwd": project,
        "permission_mode": "default",
        "tool_use_id": format!("toolu_{run}"),
    });
    let rest = match work {
        Work::Allow => json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": "git status --short && cargo check", "description": run},
        }),
        Work::Deny => json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "WebFetch",
            "tool_input": {"url": format!("https://example.com/{run}"), "prompt": "summarise"},
        }),
        Work::After(bytes) => json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": format!("make {run}"), "description": "build"},
            "tool_response": {
                "stdout": build_log(rng, bytes, &needle(run), &proof(run)),
                "stderr": "",
                "interrupted": false,
                "isImage": false,
            },
        }),
    };
    if let (Some(event), Value::Object(rest)) = (event.as_object_mut(), rest) {
        event.extend(rest);
    }
    event
}

/// The word that a search for this run asks for.
pub fn needle(run: &str) -> String {
    format!("needle{run}")
}

/// The word next to the needle. A reply that only repeats the query does not have it.
pub fn proof(run: &str) -> String {
    format!("proof{run}")
}

/// Whether a hook did the work of the event, judged by its reply.
pub fn check_reply(work: Work, stdout: &str) -> Result<(), String> {
    let reply: Value = if stdout.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(stdout).map_err(|e| format!("reply is not JSON ({e})"))?
    };
    let specific = reply.get("hookSpecificOutput").unwrap_or(&Value::Null);
    let decision = specific
        .get("permissionDecision")
        .and_then(Value::as_str)
        .unwrap_or("allow");
    match work {
        Work::Allow if decision == "allow" => Ok(()),
        Work::Allow => Err(format!("expected allow, got {decision}")),
        Work::Deny if decision == "deny" => Ok(()),
        Work::Deny => Err(format!("expected deny, got {decision}")),
        Work::After(bytes) => {
            let new = specific
                .get("updatedToolOutput")
                .ok_or("the result was not replaced")?
                .to_string();
            if new.len() * 2 > bytes {
                return Err(format!("the replacement has {} B of {bytes} B", new.len()));
            }
            if !new.contains("ctx_search") {
                return Err("the replacement does not say how to get the rest".into());
            }
            Ok(())
        }
    }
}

/// Markdown with one short section per heading, and queries whose answer is one known document.
pub struct Bulk {
    /// Label and text.
    pub documents: Vec<(String, String)>,
    sections: Vec<(usize, Vec<String>, String)>,
    words: Vec<String>,
}

impl Bulk {
    pub fn new(sections: usize, per_document: usize) -> Self {
        let mut rng = Rng::new(0x00C0_FFEE);
        let words = vocabulary(&mut rng, 4_000);
        let mut bulk = Self {
            documents: Vec::new(),
            sections: Vec::new(),
            words,
        };
        for number in 0..sections {
            let document = number / per_document.max(1);
            if bulk.documents.len() <= document {
                bulk.documents
                    .push((format!("bulk-{document:04}.md"), String::new()));
            }
            let title: Vec<String> = (0..3).map(|_| bulk.word(&mut rng)).collect();
            let id = format!("topic_{:05x}", number * 37);
            let mut body = String::new();
            for i in 1..=80 {
                body.push_str(&bulk.word(&mut rng));
                body.push(if i % 14 == 0 { '\n' } else { ' ' });
            }
            if let Some((_, text)) = bulk.documents.get_mut(document) {
                let _ = write!(text, "## {}\n\n{body}\nsee {id}\n\n", title.join(" "));
            }
            bulk.sections.push((document, title, id));
        }
        bulk
    }

    /// Few words are frequent and most are rare, as in real text.
    fn word(&self, rng: &mut Rng) -> String {
        let n = self.words.len();
        let at = (rng.below(n) * rng.below(n)) / n.max(1);
        self.words.get(at).cloned().unwrap_or_default()
    }

    /// Distinct queries: half are title words, the rest identifiers, typos and frequent words.
    pub fn queries(&self, count: usize) -> Vec<(String, Option<String>)> {
        let mut rng = Rng::new(0x5EA_2C4);
        (0..count)
            .filter_map(|i| {
                let (document, title, id) = self.sections.get(rng.below(self.sections.len()))?;
                let label = self.documents.get(*document)?.0.clone();
                Some(match i % 8 {
                    0..=3 => (title.join(" "), Some(label)),
                    4 | 5 => (id.clone(), Some(label)),
                    6 => {
                        let word = title.iter().max_by_key(|w| w.len())?;
                        let typo: String = word
                            .chars()
                            .enumerate()
                            .filter(|(at, _)| *at != word.len() / 2)
                            .map(|(_, c)| c)
                            .collect();
                        (typo, None)
                    }
                    _ => (
                        (0..3)
                            .filter_map(|_| self.words.get(rng.below(40)).cloned())
                            .collect::<Vec<_>>()
                            .join(" "),
                        None,
                    ),
                })
            })
            .collect()
    }
}

fn vocabulary(rng: &mut Rng, count: usize) -> Vec<String> {
    const START: [&str; 20] = [
        "b", "br", "c", "d", "dr", "f", "g", "gl", "h", "k", "l", "m", "n", "p", "pl", "r", "s", "st", "t",
        "v",
    ];
    const VOWEL: [&str; 7] = ["a", "e", "i", "o", "u", "ai", "ea"];
    const END: [&str; 10] = ["", "", "n", "r", "l", "s", "t", "nd", "rk", "m"];
    let mut seen = std::collections::BTreeSet::new();
    let mut words = Vec::with_capacity(count);
    while words.len() < count {
        let mut word = String::new();
        for _ in 0..2 + rng.below(3) {
            word.push_str(rng.pick(&START));
            word.push_str(rng.pick(&VOWEL));
            word.push_str(rng.pick(&END));
        }
        if seen.insert(word.clone()) {
            words.push(word);
        }
    }
    words
}
