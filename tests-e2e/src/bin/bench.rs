//! Latency, CPU and memory of our hooks and MCP server, next to the published `context-mode` npm package.
//!
//! `mise run bench -- --npm <dir>` where `<dir>` has `node_modules/context-mode`. See `docs/benchmarks.md`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "bench/events.rs"]
mod events;
#[path = "bench/fake.rs"]
mod fake;
#[path = "bench/launch.rs"]
mod launch;
#[path = "bench/mcp.rs"]
mod mcp;
#[path = "bench/proc.rs"]
mod proc;
#[path = "bench/report.rs"]
mod report;
#[path = "bench/rng.rs"]
mod rng;
#[path = "bench/side.rs"]
mod side;

use events::{Bulk, Work, check_reply, event, needle, proof};
use launch::{Launcher, Run};
use mcp::{Env, Server};
use report::{Report, Sample};
use rng::Rng;
use side::{Side, State, write};

const USAGE: &str = "\
Usage: bench [options]

  --npm <dir>     Also measure the original: <dir>/node_modules/context-mode
  --bin <path>    Measure this context-mode-rs binary instead of building the release binary
  --fake          Measure a trivial stand-in instead of our binary. Tests the harness only
  --runs <n>      Measured rounds per hook workload (default 100)
  --queries <n>   Measured searches (default 500)
  --sections <n>  Sections in the populated store, one chunk each (default 20000)
  --dir <path>    Where to put stores (default: next to the binary, so on the disk of the checkout)
  --check         Exit 1 when our side misses a budget of HK-11 or SE-12, or was not measured
  --json          JSON on stdout, table on stderr
";

const OURS: &str = "context-mode-rs";
const ORIGINAL: &str = "context-mode (npm)";
const BASELINE: &str = "baseline";

const TRUE: &str = "`/bin/true`";
const NODE: &str = "`node -e ''`";
const FINDABLE: &str = "1 MiB result until search finds it";
const RETURN: &str = "1 MiB result, hook returns, server runs";
const START: &str = "MCP server: start to tools/list";
const SEARCH: &str = "ctx_search, one query";
const EXECUTE: &str = "ctx_execute of `true`";

struct Options {
    npm: Option<PathBuf>,
    bin: Option<PathBuf>,
    fake: bool,
    runs: usize,
    queries: usize,
    sections: usize,
    dir: Option<PathBuf>,
    check: bool,
    json: bool,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut options = Self {
            npm: None,
            bin: None,
            fake: false,
            runs: 100,
            queries: 500,
            sections: 20_000,
            dir: None,
            check: false,
            json: false,
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value\n\n{USAGE}"));
            let number = |text: String| {
                text.parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or(format!("{text} is not a positive number"))
            };
            match arg.as_str() {
                "--npm" => options.npm = Some(value()?.into()),
                "--bin" => options.bin = Some(value()?.into()),
                "--runs" => options.runs = number(value()?)?,
                "--queries" => options.queries = number(value()?)?,
                "--sections" => options.sections = number(value()?)?,
                "--dir" => options.dir = Some(value()?.into()),
                "--fake" => options.fake = true,
                "--check" => options.check = true,
                "--json" => options.json = true,
                _ => return Err(format!("unknown option {arg}\n\n{USAGE}")),
            }
        }
        Ok(options)
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    let result = match args.peek().map(String::as_str) {
        Some("launch") => launch::serve().map(|()| true),
        Some("fake-hook") => fake::hook().map(|()| true),
        Some("fake-server") => fake::server().map(|()| true),
        Some("--help" | "-h") => {
            print!("{USAGE}");
            Ok(true)
        }
        _ => Options::parse(args).and_then(|options| bench(&options)),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("bench: {message}");
            ExitCode::from(2)
        }
    }
}

struct Bench {
    sides: Vec<Side>,
    project: PathBuf,
    events: PathBuf,
    node: Option<String>,
    path: String,
    runs: usize,
    warmup: usize,
    launcher: Launcher,
    rng: Rng,
    report: Report,
}

fn bench(options: &Options) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = match &options.dir {
        Some(dir) => dir.clone(),
        None => exe.parent().ok_or("no directory for the stores")?.to_path_buf(),
    };
    std::fs::create_dir_all(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let work = tempfile::Builder::new()
        .prefix("bench-work-")
        .tempdir_in(&parent)
        .map_err(|e| format!("{}: {e}", parent.display()))?;
    let root = work.path().canonicalize().map_err(|e| e.to_string())?;
    let project = root.join("project");
    let events = root.join("events");
    for dir in [&project, &events] {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    make_repository(&project)?;

    let node = real_node();
    let node_dir = node
        .as_deref()
        .and_then(|n| Path::new(n).parent())
        .map(|d| format!("{}:", d.display()))
        .unwrap_or_default();
    let path = format!("{node_dir}/usr/local/bin:/usr/bin:/bin");

    let mut rows = vec![TRUE, NODE];
    rows.extend(Work::ALL.map(Work::name));
    rows.extend([RETURN, FINDABLE, START, SEARCH, EXECUTE]);
    let mut report = Report::new(&rows);
    let mut launcher = Launcher::start()?;
    let bulk = Bulk::new(options.sections, 100);
    let mut sides = Vec::new();
    for side in candidates(options, &exe, node.as_deref(), &root, &project, &path) {
        let (name, mut side) = match side {
            Ok(side) => (side.name, side),
            Err((name, why)) => {
                report.notes.push(format!("{name}: NOT MEASURED. {why}"));
                continue;
            }
        };
        eprintln!("bench: preparing {name}");
        match side.prepare(&bulk, &mut launcher, &events) {
            Ok(()) => {
                let notes = std::mem::take(&mut side.notes);
                report
                    .notes
                    .extend(notes.into_iter().map(|n| format!("{name}: {n}")));
                sides.push(side);
            }
            Err(why) => report.notes.push(format!("{name}: NOT MEASURED. {why}")),
        }
    }

    let mut bench = Bench {
        sides,
        project,
        events,
        node,
        path,
        runs: options.runs,
        warmup: (options.runs / 10).max(3),
        launcher,
        rng: Rng::new(0xBE7C),
        report,
    };
    for state in [State::Empty, State::Populated] {
        eprintln!("bench: hooks, {} store", state.name());
        bench.hooks(state)?;
    }
    eprintln!("bench: hooks, contended store");
    bench.contended()?;
    for state in [State::Empty, State::Populated] {
        eprintln!("bench: time until found, {} store", state.name());
        bench.findable(state)?;
    }
    eprintln!("bench: server start, search, execute, idle");
    bench.server_start()?;
    bench.searches(&bulk, options.queries)?;
    bench.execute()?;
    bench.idle()?;

    let load = machine();
    bench.report.notes.push(format!(
        "load average at the end: {}",
        load.get("load").and_then(Value::as_str).unwrap_or("unknown")
    ));
    let passed = !options.check || bench.budgets();
    let table = bench.report.table();
    if options.json {
        println!("{:#}", bench.report.json(&machine()));
        eprintln!("{table}");
    } else {
        println!("{}\n\n{table}", machine());
    }
    Ok(passed)
}

type Candidate = Result<Side, (&'static str, String)>;

fn candidates(
    options: &Options,
    exe: &Path,
    node: Option<&str>,
    root: &Path,
    project: &Path,
    path: &str,
) -> Vec<Candidate> {
    let command = |parts: &[&str]| parts.iter().map(ToString::to_string).collect::<Vec<_>>();
    let agent = ["--agent", "claude-code"];
    let mut out = Vec::new();
    if options.fake {
        let exe = exe.to_string_lossy();
        out.push(Ok(Side::new(
            "fake",
            command(&[&exe, "fake-hook"]),
            command(&[&exe, "fake-server"]),
            root,
            project,
            path,
        )));
    } else {
        out.push(
            our_binary(options.bin.as_deref())
                .map_err(|e| (OURS, e))
                .map(|binary| {
                    Side::new(
                        OURS,
                        command(&[&binary, "hook", agent[0], agent[1]]),
                        command(&[&binary, "mcp", agent[0], agent[1]]),
                        root,
                        project,
                        path,
                    )
                }),
        );
    }
    if let Some(dir) = &options.npm {
        let package = dir.join("node_modules/context-mode");
        out.push(match (node, package.canonicalize()) {
            (Some(node), Ok(package)) => {
                let file = |name: &str| package.join(name).to_string_lossy().into_owned();
                // The command that `context-mode setup --print <agent> --json` prints, with the agent's own id.
                Ok(Side::new(
                    ORIGINAL,
                    command(&[node, &file("hook.mjs"), agent[0], agent[1]]),
                    command(&[node, &file("server.mjs"), agent[0], agent[1]]),
                    root,
                    project,
                    path,
                ))
            }
            (None, _) => Err((ORIGINAL, "node is not on PATH".into())),
            (_, Err(e)) => Err((ORIGINAL, format!("{}: {e}", package.display()))),
        });
    }
    out
}

fn our_binary(given: Option<&Path>) -> Result<String, String> {
    let binary = if let Some(path) = given {
        path.to_path_buf()
    } else {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            .args(["build", "--release", "-p", "cm-cli", "--message-format=json"])
            .current_dir(root)
            .stderr(std::process::Stdio::inherit())
            .output()
            .map_err(|e| format!("cannot run cargo: {e}"))?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|m| Some(PathBuf::from(m.get("executable")?.as_str()?)))
            .next_back()
            .ok_or("cargo built no binary")?
    };
    let binary = binary
        .canonicalize()
        .map_err(|e| format!("{}: {e}", binary.display()))?;
    Ok(binary.to_string_lossy().into_owned())
}

/// The Node.js binary itself, because `node` on PATH may be a version manager that adds its own start time.
fn real_node() -> Option<String> {
    let out = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .ok()?;
    let path = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!path.is_empty()).then_some(path)
}

/// The least that git accepts as a repository, so no `git` process and no user configuration is involved.
fn make_repository(project: &Path) -> Result<(), String> {
    for dir in ["objects", "refs/heads"] {
        std::fs::create_dir_all(project.join(".git").join(dir)).map_err(|e| e.to_string())?;
    }
    write(&project.join(".git/HEAD"), "ref: refs/heads/main\n")?;
    write(
        &project.join(".git/config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
    )
}

fn run_sample(run: &Run) -> Sample {
    Sample {
        wall_ms: run.wall_ms,
        cpu_ms: run.cpu_ms,
        rss_mib: run.rss_mib,
    }
}

#[derive(Clone, Copy)]
enum Job {
    True,
    Node,
    Hook(usize, Work),
}

impl Bench {
    /// Every round runs each workload once on each side, in a new random order. All runs of a round that share a
    /// workload get the same event.
    fn rounds(&mut self, store: &str, reset: Option<State>) -> Result<(), String> {
        let mut jobs = vec![Job::True];
        if self.node.is_some() {
            jobs.push(Job::Node);
        }
        for work in Work::ALL {
            jobs.extend((0..self.sides.len()).map(|side| Job::Hook(side, work)));
        }
        for round in 0..self.warmup + self.runs {
            let run = format!("{store}{round}");
            for (i, work) in Work::ALL.into_iter().enumerate() {
                let body = event(work, &format!("{run}x{i}"), &mut self.rng, &self.project);
                write(&self.events.join(format!("{i}.json")), &body.to_string())?;
            }
            self.rng.shuffle(&mut jobs);
            for job in &jobs {
                self.one(*job, store, reset, round >= self.warmup)?;
            }
        }
        Ok(())
    }

    fn one(&mut self, job: Job, store: &str, reset: Option<State>, counts: bool) -> Result<(), String> {
        let (row, side, done) = match job {
            Job::True | Job::Node => {
                let (row, argv) = match (job, &self.node) {
                    (Job::Node, Some(node)) => {
                        ("`node -e ''`", vec![node.clone(), "-e".to_owned(), String::new()])
                    }
                    _ => (TRUE, vec!["/bin/true".to_owned()]),
                };
                let env: Env = vec![("PATH".to_owned(), self.path.clone())];
                let done = self.launcher.run(&argv, &self.project, &env, None)?;
                (row, BASELINE, done)
            }
            Job::Hook(at, work) => {
                let side = self.sides.get(at).ok_or("no such side")?;
                if let Some(state) = reset {
                    side.reset("live", state)?;
                }
                let number = Work::ALL.iter().position(|w| *w == work).unwrap_or(0);
                let file = self.events.join(format!("{number}.json"));
                let done = self
                    .launcher
                    .run(&side.hook, &self.project, &side.env("live"), Some(&file))?;
                if let Err(why) = check_reply(work, &done.stdout) {
                    self.report.fail(work.name(), side.name, why);
                    return Ok(());
                }
                (work.name(), side.name, done)
            }
        };
        if counts {
            let store = if side == BASELINE { "none" } else { store };
            self.report.add(row, store, side, run_sample(&done));
        }
        Ok(())
    }

    fn hooks(&mut self, state: State) -> Result<(), String> {
        self.rounds(state.name(), Some(state))
    }

    /// Populated store, an MCP server connected to it, and a second process that stores 8 KiB results through the same
    /// program ten times a second. The store is not reset between runs.
    fn contended(&mut self) -> Result<(), String> {
        let stop = Arc::new(AtomicBool::new(false));
        let mut servers = Vec::new();
        let mut writers = Vec::new();
        for side in &self.sides {
            side.reset("live", State::Populated)?;
            let mut server = side.serve("live")?;
            server.tool_ok("ctx_search", &json!({"queries": ["anything"]}))?;
            servers.push(server);
            let name = side.name;
            let (hook, env) = (side.hook.clone(), side.env("live"));
            let (project, stop) = (self.project.clone(), Arc::clone(&stop));
            let file = self.events.join(format!("writer-{}.json", writers.len()));
            writers.push(std::thread::spawn(move || {
                (name, background_writer(&hook, &project, &env, &file, &stop))
            }));
        }
        let result = self.rounds("contended", None);
        stop.store(true, Ordering::Relaxed);
        for writer in writers {
            let (name, outcome) = writer.join().map_err(|_| "the background writer panicked")?;
            let (stored, failed, per_second) = outcome?;
            self.report.notes.push(format!(
                "{name}: the background writer stored {stored} results, {per_second:.1} per second, {failed} failed"
            ));
        }
        for server in servers {
            server.close();
        }
        result
    }

    /// From the start of the hook until `ctx_search` on a running server returns the line that the hook stored.
    fn findable(&mut self, state: State) -> Result<(), String> {
        let runs = (self.runs / 4).max(5);
        let mut order: Vec<usize> = (0..self.sides.len()).collect();
        for round in 0..runs + 2 {
            let run = format!("find{}{round}", state.name());
            let file = self.events.join("find.json");
            let work = Work::After(1024 * 1024);
            let body = event(work, &run, &mut self.rng, &self.project);
            write(&file, &body.to_string())?;
            self.rng.shuffle(&mut order);
            for side in order.iter().filter_map(|i| self.sides.get(*i)) {
                side.reset("live", state)?;
                let mut server = side.serve("live")?;
                server.tool_ok("ctx_search", &json!({"queries": ["anything"]}))?;
                let before = proc::cpu_ms(server.pid()).unwrap_or(0.0);

                let start = Instant::now();
                let done = self
                    .launcher
                    .run(&side.hook, &self.project, &side.env("live"), Some(&file))?;
                let found = loop {
                    let reply = server.tool_ok("ctx_search", &json!({"queries": [needle(&run)]}))?;
                    if reply.contains(&proof(&run)) {
                        break true;
                    }
                    if start.elapsed() > Duration::from_secs(30) {
                        break false;
                    }
                };
                let wall_ms = start.elapsed().as_secs_f64() * 1e3;

                if !found {
                    self.report
                        .fail(FINDABLE, side.name, "not found within 30 s".into());
                } else if round >= 2 {
                    let after = proc::cpu_ms(server.pid()).unwrap_or(0.0);
                    let sample = Sample {
                        wall_ms,
                        cpu_ms: done.cpu_ms + after - before,
                        rss_mib: done.rss_mib.max(proc::peak_rss_mib(server.pid()).unwrap_or(0.0)),
                    };
                    self.report
                        .add(RETURN, state.name(), side.name, run_sample(&done));
                    self.report.add(FINDABLE, state.name(), side.name, sample);
                }
                server.close();
            }
        }
        Ok(())
    }

    fn server_start(&mut self) -> Result<(), String> {
        for side in &self.sides {
            side.reset("live", State::Populated)?;
        }
        let mut order: Vec<usize> = (0..self.sides.len()).collect();
        for round in 0..self.warmup + self.runs {
            self.rng.shuffle(&mut order);
            for side in order.iter().filter_map(|i| self.sides.get(*i)) {
                let env = side.env("live");
                let start = Instant::now();
                let mut server = Server::start(&side.server, &self.project, &env)?;
                server.handshake()?;
                let wall_ms = start.elapsed().as_secs_f64() * 1e3;
                if round >= self.warmup {
                    let sample = server_sample(&server, wall_ms, 0.0);
                    self.report.add(START, "populated", side.name, sample);
                }
                server.close();
            }
        }
        Ok(())
    }

    fn searches(&mut self, bulk: &Bulk, count: usize) -> Result<(), String> {
        let mut servers = Vec::new();
        for side in &self.sides {
            side.reset("live", State::Populated)?;
            servers.push((side.name, side.serve("live")?, 0_usize));
        }
        let warmup = (count / 10).max(5);
        let queries = bulk.queries(warmup + count);
        let mut labelled = 0_usize;
        for (i, (query, label)) in queries.iter().enumerate() {
            labelled += usize::from(label.is_some());
            self.rng.shuffle(&mut servers);
            for (name, server, found) in &mut servers {
                let before = proc::cpu_ms(server.pid()).unwrap_or(0.0);
                let start = Instant::now();
                let reply = server.tool_ok("ctx_search", &json!({"queries": [query]}))?;
                let wall_ms = start.elapsed().as_secs_f64() * 1e3;
                *found += usize::from(label.as_ref().is_some_and(|l| reply.contains(l.as_str())));
                if i < warmup {
                    continue;
                }
                if reply.contains("bulk-") {
                    let sample = server_sample(server, wall_ms, before);
                    self.report.add(SEARCH, "populated", name, sample);
                } else {
                    self.report.fail(SEARCH, name, format!("no hit for `{query}`"));
                }
            }
        }
        for (name, server, found) in servers {
            self.report.notes.push(format!(
                "{name}: the expected document was in the reply for {found} of {labelled} searches that have one"
            ));
            server.close();
        }
        Ok(())
    }

    fn execute(&mut self) -> Result<(), String> {
        let mut servers = Vec::new();
        for side in &self.sides {
            side.reset("live", State::Populated)?;
            servers.push((side.name, side.serve("live")?));
        }
        for round in 0..self.warmup + self.runs {
            self.rng.shuffle(&mut servers);
            for (name, server) in &mut servers {
                let before = proc::cpu_ms(server.pid()).unwrap_or(0.0);
                let start = Instant::now();
                let reply = server.tool_ok("ctx_execute", &json!({"language": "shell", "code": "true"}))?;
                let wall_ms = start.elapsed().as_secs_f64() * 1e3;
                if !reply.starts_with("exit 0") {
                    self.report.fail(EXECUTE, name, reply);
                } else if round >= self.warmup {
                    let sample = server_sample(server, wall_ms, before);
                    self.report.add(EXECUTE, "populated", name, sample);
                }
            }
        }
        for (_, server) in servers {
            server.close();
        }
        Ok(())
    }

    /// Both servers idle at the same time, after one search each.
    fn idle(&mut self) -> Result<(), String> {
        const SECONDS: u32 = 10;
        let mut servers = Vec::new();
        for side in &self.sides {
            side.reset("live", State::Populated)?;
            let mut server = side.serve("live")?;
            server.tool_ok("ctx_search", &json!({"queries": ["anything"]}))?;
            servers.push((side.name, server, 0.0));
        }
        std::thread::sleep(Duration::from_secs(3));
        for (_, server, before) in &mut servers {
            *before = proc::cpu_ms(server.pid()).unwrap_or(0.0);
        }
        std::thread::sleep(Duration::from_secs(u64::from(SECONDS)));
        for (name, server, before) in servers {
            let used = proc::cpu_ms(server.pid()).unwrap_or(0.0) - before;
            self.report.notes.push(format!(
                "{name}: idle server for {SECONDS} s: {:.3} % of one CPU, {:.1} MiB resident, {} child processes",
                used / f64::from(SECONDS) / 10.0,
                proc::rss_mib(server.pid()).unwrap_or(0.0),
                proc::children(server.pid()),
            ));
            server.close();
        }
        Ok(())
    }

    /// HK-11 and SE-12. Adds one line per budget and says whether all are met.
    fn budgets(&mut self) -> bool {
        let mut budgets: Vec<(&str, &str, &str, f64)> = Vec::new();
        for state in [State::Empty, State::Populated] {
            for work in Work::ALL {
                let limit = if matches!(work, Work::After(n) if n > 8 * 1024) {
                    20.0
                } else {
                    10.0
                };
                budgets.push(("HK-11", work.name(), state.name(), limit));
            }
        }
        budgets.push(("SE-12", SEARCH, "populated", 30.0));
        let name = self
            .sides
            .iter()
            .map(|s| s.name)
            .find(|n| *n != ORIGINAL)
            .unwrap_or(OURS);
        let mut all = self.report.failed_runs(name) == 0;
        for (id, row, store, limit) in budgets {
            let p95 = self.report.p95(row, store, name);
            let met = p95.is_some_and(|v| v < limit || (id == "SE-12" && v <= limit));
            all &= met;
            let value = p95.map_or("not measured".to_owned(), |v| format!("{v:.2} ms"));
            let verdict = if met { "PASS" } else { "FAIL" };
            self.report.notes.push(format!(
                "{verdict} {id}: {row}, {store} store: p95 {value}, budget {limit} ms"
            ));
        }
        all
    }
}

fn server_sample(server: &Server, wall_ms: f64, cpu_before: f64) -> Sample {
    Sample {
        wall_ms,
        cpu_ms: proc::cpu_ms(server.pid()).unwrap_or(0.0) - cpu_before,
        rss_mib: proc::peak_rss_mib(server.pid()).unwrap_or(0.0),
    }
}

/// Returns stored results, failed runs and results per second.
fn background_writer(
    hook: &[String],
    project: &Path,
    env: &Env,
    file: &Path,
    stop: &AtomicBool,
) -> Result<(u32, u32, f64), String> {
    const PERIOD: Duration = Duration::from_millis(100);
    let mut launcher = Launcher::start()?;
    let mut rng = Rng::new(0x0077_7217);
    let work = Work::After(8 * 1024);
    let (mut stored, mut failed) = (0, 0);
    let start = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let next = Instant::now() + PERIOD;
        let body = event(work, &format!("writer{stored}y{failed}"), &mut rng, project);
        write(file, &body.to_string())?;
        let done = launcher.run(hook, project, env, Some(file))?;
        if check_reply(work, &done.stdout).is_ok() {
            stored += 1;
        } else {
            failed += 1;
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    Ok((stored, failed, f64::from(stored) / start.elapsed().as_secs_f64()))
}

fn machine() -> Value {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let cpu = read("/proc/cpuinfo")
        .lines()
        .find_map(|l| Some(l.strip_prefix("model name")?.split_once(':')?.1.trim().to_owned()));
    json!({
        "cpu": cpu,
        "threads": std::thread::available_parallelism().map_or(0, usize::from),
        "kernel": read("/proc/sys/kernel/osrelease").trim(),
        "load": read("/proc/loadavg").trim(),
    })
}
