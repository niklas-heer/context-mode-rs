//! One program under test: its commands, its isolated directories and its store templates.

use std::fs::{self, File};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::events::{Bulk, Work, check_reply, event, needle, proof};
use crate::launch::Launcher;
use crate::mcp::{Env, Server};
use crate::rng::Rng;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The schema exists and nothing is stored.
    Empty,
    Populated,
}

impl State {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Populated => "populated",
        }
    }
}

pub struct Side {
    pub name: &'static str,
    pub hook: Vec<String>,
    pub server: Vec<String>,
    /// What this side said and did before the measurement, for the report.
    pub notes: Vec<String>,
    root: PathBuf,
    project: PathBuf,
    path: String,
}

impl Side {
    pub fn new(
        name: &'static str,
        hook: Vec<String>,
        server: Vec<String>,
        work: &Path,
        project: &Path,
        path: &str,
    ) -> Self {
        Self {
            name,
            hook,
            server,
            notes: Vec::new(),
            root: work.join(name),
            project: project.to_path_buf(),
            path: path.to_owned(),
        }
    }

    /// The same environment for both programs. Each reads only its own variable.
    pub fn env(&self, home: &str) -> Env {
        let home = self.root.join(home);
        [
            ("HOME", home.clone()),
            ("CONTEXT_MODE_RS_HOME", home.join(".context-mode-rs")),
            ("CONTEXT_MODE_DATA_DIR", home.join(".context-mode")),
            ("CLAUDE_CONFIG_DIR", home.join(".claude")),
            ("CLAUDE_PROJECT_DIR", self.project.clone()),
            ("TMPDIR", self.root.join("tmp")),
            ("PATH", PathBuf::from(&self.path)),
            ("LANG", PathBuf::from("C.UTF-8")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_string_lossy().into_owned()))
        .collect()
    }

    /// Starts a server on a home and does the handshake.
    pub fn serve(&self, home: &str) -> Result<Server, String> {
        let mut server = Server::start(&self.server, &self.project, &self.env(home))?;
        server.handshake()?;
        Ok(server)
    }

    /// Makes `live` an exact copy of a template. The copy is on disk and in the page cache before this returns, so
    /// that the measured program neither reads a cold file nor pays for writing the copy.
    pub fn reset(&self, live: &str, state: State) -> Result<(), String> {
        let target = self.root.join(live);
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        copy_tree(&self.root.join(state.name()), &target)
    }

    /// Builds both templates and checks that the program does the work of each event.
    pub fn prepare(&mut self, bulk: &Bulk, launcher: &mut Launcher, events: &Path) -> Result<(), String> {
        fs::create_dir_all(self.root.join("tmp")).map_err(|e| e.to_string())?;

        fs::create_dir_all(self.root.join(State::Empty.name())).map_err(|e| e.to_string())?;
        let mut server = self.serve(State::Empty.name())?;
        server.tool_ok("ctx_search", &json!({"queries": ["anything"]}))?;
        server.close();
        self.use_store(State::Empty.name(), launcher, events)?;

        self.reset("check", State::Empty)?;
        self.check_hooks(launcher, events)?;
        self.check_sandbox()?;

        self.reset(State::Populated.name(), State::Empty)?;
        let mut server = self.serve(State::Populated.name())?;
        let mut chunks = 0;
        for (label, text) in &bulk.documents {
            let reply = server.tool_ok("ctx_index", &json!({"content": text, "source": label}))?;
            chunks += number_before(&reply, "chunk").unwrap_or(0);
        }
        server.close();
        self.use_store(State::Populated.name(), launcher, events)?;
        self.notes.push(if chunks == 0 {
            "ctx_index does not say how many chunks it stored".into()
        } else {
            format!("ctx_index reports {chunks} chunks in the populated store")
        });
        Ok(())
    }

    /// A few small events after the server has ended. A store in use was last written by a hook. The first write after
    /// a server has tidied up can cost more, and no measured run should be that one each time.
    fn use_store(&self, home: &str, launcher: &mut Launcher, events: &Path) -> Result<(), String> {
        let mut rng = Rng::new(0x05ED);
        let file = events.join("use.json");
        for i in 0..3 {
            let event = event(Work::Allow, &format!("use{i}"), &mut rng, &self.project);
            write(&file, &event.to_string())?;
            launcher.run(&self.hook, &self.project, &self.env(home), Some(&file))?;
        }
        Ok(())
    }

    /// Runs each event once, checks the reply, and reads the stored text back through the server.
    fn check_hooks(&mut self, launcher: &mut Launcher, events: &Path) -> Result<(), String> {
        let mut rng = Rng::new(0xC4EC);
        for (i, work) in Work::ALL.into_iter().enumerate() {
            let run = format!("check{i}");
            let file = events.join("check.json");
            write(&file, &event(work, &run, &mut rng, &self.project).to_string())?;
            let done = launcher.run(&self.hook, &self.project, &self.env("check"), Some(&file))?;
            check_reply(work, &done.stdout)
                .map_err(|e| format!("{}: {e}. {}", work.name(), done.stderr.trim()))?;
            if let Work::After(bytes) = work {
                self.notes.push(format!(
                    "{}: the agent gets {} B of {bytes} B",
                    work.name(),
                    done.stdout.len()
                ));
            }
        }
        let mut server = self.serve("check")?;
        for (i, work) in Work::ALL.into_iter().enumerate() {
            if !matches!(work, Work::After(_)) {
                continue;
            }
            let run = format!("check{i}");
            let reply = server.tool_ok("ctx_search", &json!({"queries": [needle(&run)]}))?;
            if !reply.contains(&proof(&run)) {
                return Err(format!("{}: the stored text is not found", work.name()));
            }
        }
        server.close();
        Ok(())
    }

    /// Asks the program what code in `ctx_execute` can do, because that decides what its time pays for.
    fn check_sandbox(&mut self) -> Result<(), String> {
        let outside = self.root.join("check/outside.txt");
        write(&outside, "visible")?;
        let mut server = self.serve("check")?;
        let mut probe = |code: String| -> Result<String, String> {
            Ok(server
                .tool("ctx_execute", &json!({"language": "shell", "code": code}))?
                .text)
        };
        let home = probe(format!("cat '{}' || true", outside.display()))?;
        probe("touch made-by-probe || true".into())?;
        server.close();
        let made = self.project.join("made-by-probe");
        let kept = made.exists();
        if kept {
            fs::remove_file(&made).map_err(|e| e.to_string())?;
        }
        self.notes.push(format!(
            "ctx_execute {} a file in the home directory, and a file it writes in the project is {}",
            if home.contains("visible") {
                "can read"
            } else {
                "cannot read"
            },
            if kept { "kept" } else { "dropped" },
        ));
        Ok(())
    }
}

fn number_before(text: &str, word: &str) -> Option<u64> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.windows(2).find_map(|pair| match pair {
        [number, unit] if unit.starts_with(word) => number.replace([',', '.'], "").parse().ok(),
        _ => None,
    })
}

pub fn write(path: &Path, text: &str) -> Result<(), String> {
    File::create(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    let say = |e: std::io::Error| format!("{}: {e}", from.display());
    fs::create_dir_all(to).map_err(say)?;
    fs::set_permissions(to, fs::metadata(from).map_err(say)?.permissions()).map_err(say)?;
    for entry in fs::read_dir(from).map_err(say)? {
        let entry = entry.map_err(say)?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(say)?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target).map_err(say)?;
            let mut copy = File::open(&target).map_err(say)?;
            copy.sync_all().map_err(say)?;
            let mut buffer = vec![0_u8; 1 << 20];
            while copy.read(&mut buffer).map_err(say)? > 0 {}
        }
    }
    Ok(())
}
