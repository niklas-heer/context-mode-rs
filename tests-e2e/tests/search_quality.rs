//! Search quality over a fixed corpus, measured through the MCP server only. Covers SE-2, SE-3, SE-5 and SE-11.
//!
//! Documents and labels are in `search/`. The labels come from how the documents were written. No search engine was
//! asked. `dev.tsv` is for tuning, `heldout.tsv` decides.
//!
//! `SEARCH_QUALITY_SERVER="<program> <args>"` asks another MCP server and prints the table without the floors.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

#[path = "../src/bin/bench/mcp.rs"]
#[allow(dead_code, reason = "shared with the benchmark, which uses all of it")]
mod mcp;
#[path = "../src/bin/bench/rng.rs"]
mod rng;

use mcp::{Env, Server};
use rng::Rng;

/// Share of the expected documents among the first five.
const RECALL_FLOOR: f64 = 0.96;
/// Mean of 1 / (position of the first expected document), 0 when it is not among the first ten.
const MRR_FLOOR: f64 = 0.80;
const PAGE: usize = 5;
/// Generated logs without an answer to any query.
const NOISE_DOCUMENTS: usize = 60;

type Res<T> = Result<T, String>;

struct Document {
    /// Three digits, as in the query files.
    id: String,
    /// What the index calls it: `d017.log`. It tells nothing about the content, but keeps the file type.
    label: String,
    text: String,
}

struct Query {
    kind: String,
    text: String,
    /// Labels of the documents that answer it.
    expected: BTreeSet<String>,
}

fn search_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("search")
}

fn read(path: &Path) -> Res<String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn corpus() -> Res<Vec<Document>> {
    let dir = search_dir().join("corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Ok(Document {
                id: name.chars().take(3).collect(),
                label: format!("d{name}"),
                text: read(path)?,
            })
        })
        .collect()
}

fn queries(set: &str, corpus: &[Document]) -> Res<Vec<Query>> {
    read(&search_dir().join(set))?
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|line| {
            let mut columns = line.split('\t');
            let (Some(kind), Some(text), Some(ids), None) =
                (columns.next(), columns.next(), columns.next(), columns.next())
            else {
                return Err(format!("{set}: expected three columns in `{line}`"));
            };
            let expected = ids
                .split(',')
                .map(|id| {
                    corpus
                        .iter()
                        .find(|d| d.id == id)
                        .map(|d| d.label.clone())
                        .ok_or(format!("{set}: no document {id}"))
                })
                .collect::<Res<_>>()?;
            Ok(Query {
                kind: kind.to_owned(),
                text: text.to_owned(),
                expected,
            })
        })
        .collect()
}

/// Logs that share everyday words with the corpus (build, test, error, server) and nothing else.
fn noise_documents() -> Vec<(String, String)> {
    const SUBJECT: [&str; 12] = [
        "build", "test", "server", "cache", "worker", "request", "module", "error", "step", "file", "update",
        "job",
    ];
    const VERB: [&str; 8] = [
        "started", "finished", "skipped", "failed", "passed", "written", "checked", "loaded",
    ];
    let mut rng = Rng::new(0x0D15_7AC7);
    (0..NOISE_DOCUMENTS)
        .map(|n| {
            let mut text = String::new();
            for line in 0..20 + rng.below(60) {
                let _ = writeln!(
                    text,
                    "{line:>4} {} {} {} in {} ms",
                    rng.pick(&SUBJECT),
                    rng.below(500),
                    rng.pick(&VERB),
                    rng.below(9_000)
                );
            }
            (format!("n{n:03}.log"), text)
        })
        .collect()
}

#[derive(Default, Clone, Copy)]
struct Score {
    queries: u32,
    recall: f64,
    reciprocal: f64,
}

impl Score {
    fn add(&mut self, recall: f64, reciprocal: f64) {
        self.queries += 1;
        self.recall += recall;
        self.reciprocal += reciprocal;
    }

    fn recall_at_5(&self) -> f64 {
        self.recall / f64::from(self.queries.max(1))
    }

    fn mrr_at_10(&self) -> f64 {
        self.reciprocal / f64::from(self.queries.max(1))
    }
}

/// Labels in the order in which a reply names them first. A label inside a longer word does not count.
fn ranked_labels<'a>(reply: &str, labels: &'a [String]) -> Vec<&'a str> {
    let mut found: Vec<(usize, &str)> = labels
        .iter()
        .filter_map(|label| {
            let at = reply.match_indices(label.as_str()).find(|(at, m)| {
                let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                !word(reply.get(..*at).and_then(|s| s.chars().next_back()))
                    && !word(reply.get(at + m.len()..).and_then(|s| s.chars().next()))
            })?;
            Some((at.0, label.as_str()))
        })
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, label)| label).take(PAGE).collect()
}

/// Recall among the first page, and 1 / position of the first expected document on both pages.
fn score(first: &[&str], second: &[&str], expected: &BTreeSet<String>) -> (f64, f64) {
    let hits = first.iter().filter(|l| expected.contains(**l)).count();
    let count = |n: usize| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
    let position = |page: &[&str]| page.iter().position(|l| expected.contains(*l));
    let rank = position(first).or_else(|| position(second).map(|p| PAGE + p));
    (
        count(hits) / count(expected.len().max(1)),
        rank.map_or(0.0, |r| 1.0 / count(r + 1)),
    )
}

struct Index {
    server: Server,
    labels: Vec<String>,
    /// Keeps the store and the project until the server has ended.
    _home: tempfile::TempDir,
}

impl Index {
    /// Starts the server in an empty home and indexes the corpus file by file, in a fixed random order, because
    /// newer sources may rank higher (SE-2).
    fn build(argv: &[String], corpus: &[Document]) -> Res<Self> {
        let home = tempfile::tempdir().map_err(|e| e.to_string())?;
        let root = home.path().canonicalize().map_err(|e| e.to_string())?;
        let project = root.join("project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        let path = std::env::var("PATH").unwrap_or_default();
        let text = |p: PathBuf| p.to_string_lossy().into_owned();
        let env: Env = vec![
            ("HOME".into(), text(root.clone())),
            ("CONTEXT_MODE_RS_HOME".into(), text(root.join("data"))),
            ("CONTEXT_MODE_DATA_DIR".into(), text(root.join("data"))),
            ("CLAUDE_CONFIG_DIR".into(), text(root.join("claude"))),
            ("CLAUDE_PROJECT_DIR".into(), text(project.clone())),
            ("PATH".into(), path),
        ];
        let mut server = Server::start(argv, &project, &env)?;
        server.handshake()?;

        let mut files: Vec<(String, String)> =
            corpus.iter().map(|d| (d.label.clone(), d.text.clone())).collect();
        files.extend(noise_documents());
        Rng::new(0x0BDE_2026).shuffle(&mut files);
        let mut labels = Vec::new();
        for (label, text) in files {
            std::fs::write(project.join(&label), text).map_err(|e| e.to_string())?;
            server.tool_ok("ctx_index", &json!({"path": label, "source": label}))?;
            labels.push(label);
        }
        Ok(Self {
            server,
            labels,
            _home: home,
        })
    }

    fn page(&mut self, query: &str, offset: usize) -> Res<Vec<String>> {
        let mut arguments = json!({"queries": [query]});
        if let (Some(map), true) = (arguments.as_object_mut(), offset > 0) {
            map.insert("offset".into(), offset.into());
        }
        let reply = self.server.tool_ok("ctx_search", &arguments)?;
        Ok(ranked_labels(&reply, &self.labels)
            .into_iter()
            .map(str::to_owned)
            .collect())
    }

    /// Asks every query. Returns the scores per kind, the total, and the queries whose first hit is wrong.
    fn evaluate(&mut self, queries: &[Query]) -> Res<(BTreeMap<String, Score>, Score, Vec<String>)> {
        let mut kinds: BTreeMap<String, Score> = BTreeMap::new();
        let mut total = Score::default();
        let mut misses = Vec::new();
        for query in queries {
            let first = self.page(&query.text, 0)?;
            let hit = first.iter().any(|l| query.expected.contains(l));
            let second = if hit || first.is_empty() {
                Vec::new()
            } else {
                self.page(&query.text, PAGE)?
            };
            let names = |page: &[String]| page.iter().map(String::as_str).collect::<Vec<_>>().join(" ");
            let (recall, reciprocal) = score(
                &first.iter().map(String::as_str).collect::<Vec<_>>(),
                &second.iter().map(String::as_str).collect::<Vec<_>>(),
                &query.expected,
            );
            kinds
                .entry(query.kind.clone())
                .or_default()
                .add(recall, reciprocal);
            total.add(recall, reciprocal);
            if reciprocal < 1.0 {
                misses.push(format!(
                    "{reciprocal:.2} {} `{}` wants {:?}, got {} | {}",
                    query.kind,
                    query.text,
                    query.expected,
                    names(&first),
                    names(&second)
                ));
            }
        }
        Ok((kinds, total, misses))
    }
}

fn table(set: &str, kinds: &BTreeMap<String, Score>, total: &Score) -> String {
    let mut out = format!(
        "\n{set}\n{:<12} {:>7} {:>9} {:>7}\n",
        "kind", "queries", "recall@5", "MRR@10"
    );
    for (kind, score) in kinds
        .iter()
        .map(|(k, s)| (k.as_str(), s))
        .chain([("total", total)])
    {
        let _ = writeln!(
            out,
            "{kind:<12} {:>7} {:>9.3} {:>7.3}",
            score.queries,
            score.recall_at_5(),
            score.mrr_at_10()
        );
    }
    out
}

/// The binary of this build. Cargo does nothing when it is up to date.
fn our_server() -> Res<Vec<String>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args(["build", "-p", "cm-cli", "--message-format=json"])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
        .stderr(std::process::Stdio::inherit());
    if !cfg!(debug_assertions) {
        command.arg("--release");
    }
    let output = command.output().map_err(|e| format!("cannot run cargo: {e}"))?;
    let binary = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|m| Some(m.get("executable")?.as_str()?.to_owned()))
        .next_back()
        .ok_or("cargo built no context-mode-rs")?;
    Ok(vec![binary, "mcp".into(), "--agent".into(), "claude-code".into()])
}

#[test]
fn se_2_se_3_se_11_search_finds_the_right_document() {
    let other = std::env::var("SEARCH_QUALITY_SERVER").ok();
    let argv = match &other {
        Some(command) => command.split_whitespace().map(str::to_owned).collect(),
        None => our_server().unwrap(),
    };
    let corpus = corpus().unwrap();
    let mut index = Index::build(&argv, &corpus).unwrap();

    // Only dev misses are listed. Nobody should tune against single held-out queries.
    let (kinds, total, misses) = index.evaluate(&queries("dev.tsv", &corpus).unwrap()).unwrap();
    println!("{}{}", table("dev", &kinds, &total), misses.join("\n"));
    let (kinds, total, _) = index.evaluate(&queries("heldout.tsv", &corpus).unwrap()).unwrap();
    println!("{}", table("held-out", &kinds, &total));
    index.server.close();

    if other.is_none() {
        assert!(
            total.recall_at_5() >= RECALL_FLOOR && total.mrr_at_10() >= MRR_FLOOR,
            "held-out recall@5 {:.3} (floor {RECALL_FLOOR}), MRR@10 {:.3} (floor {MRR_FLOOR})",
            total.recall_at_5(),
            total.mrr_at_10()
        );
    }
}

/// The metric code and the MCP path work without our binary.
#[test]
fn the_check_itself_works_with_a_stand_in_server() {
    let corpus = corpus().unwrap();
    let argv = [env!("CARGO_BIN_EXE_bench").to_owned(), "fake-server".to_owned()];
    let mut index = Index::build(&argv, &corpus).unwrap();
    let (kinds, total, _) = index.evaluate(&queries("dev.tsv", &corpus).unwrap()).unwrap();
    index.server.close();
    // The stand-in compares plain lower-case substrings: exact text works, typos cannot.
    assert!(
        kinds["exact"].recall_at_5() > 0.9,
        "{}",
        table("stand-in", &kinds, &total)
    );
    assert!(
        kinds["typo"].mrr_at_10() < 0.9,
        "{}",
        table("stand-in", &kinds, &total)
    );
}

#[test]
fn metrics_are_computed_as_documented() {
    let labels: Vec<String> = ["d001.log", "d002.md", "d003.rs"].map(str::to_owned).to_vec();
    let reply = "1. d003.rs: text\n2. xd001.logs d002.md: text\n3. d003.rs again";
    assert_eq!(ranked_labels(reply, &labels), ["d003.rs", "d002.md"]);

    let expected = |l: &[&str]| l.iter().map(ToString::to_string).collect::<BTreeSet<_>>();
    let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
    assert!(close(score(&["a", "b"], &[], &expected(&["b"])), (1.0, 0.5)));
    assert!(close(score(&["a", "b"], &[], &expected(&["b", "c"])), (0.5, 0.5)));
    assert!(close(
        score(&["a"], &["x", "b"], &expected(&["b"])),
        (0.0, 1.0 / 7.0)
    ));
    assert!(close(score(&["a"], &["x"], &expected(&["b"])), (0.0, 0.0)));
}

/// Checks the labels against the documents with plain string comparison, not with a search engine.
#[test]
fn labels_match_the_documents() {
    let corpus = corpus().unwrap();
    assert!(corpus.len() >= 60);
    let noise = noise_documents();
    let dev = queries("dev.tsv", &corpus).unwrap();
    let heldout = queries("heldout.tsv", &corpus).unwrap();
    assert!(heldout.len() >= 120);

    let texts = |set: &[Query]| set.iter().map(|q| q.text.to_lowercase()).collect::<BTreeSet<_>>();
    assert_eq!(texts(&dev).len(), dev.len(), "a dev query appears twice");
    assert_eq!(
        texts(&heldout).len(),
        heldout.len(),
        "a held-out query appears twice"
    );
    assert!(
        texts(&dev).is_disjoint(&texts(&heldout)),
        "a query is in both sets"
    );

    for query in dev.iter().chain(&heldout) {
        let needle = query.text.to_lowercase();
        let holders: BTreeSet<String> = corpus
            .iter()
            .filter(|d| d.text.to_lowercase().contains(&needle))
            .map(|d| d.label.clone())
            .collect();
        match query.kind.as_str() {
            // These must stand in the expected documents word for word, and nowhere else.
            "exact" | "identifier" | "cjk" => {
                assert_eq!(holders, query.expected, "{}", query.text);
                assert!(noise.iter().all(|(_, t)| !t.contains(&needle)), "{}", query.text);
            }
            // These must not, or they would not test what they claim.
            "typo" | "inflection" | "accent" => assert!(holders.is_empty(), "{}", query.text),
            "natural" | "noise" => {}
            other => panic!("unknown kind {other}"),
        }
    }
}
