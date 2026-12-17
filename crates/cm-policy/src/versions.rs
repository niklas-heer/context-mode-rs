//! The policy files below `<home>/policy`. All are private to the user.
//!
//! `active` and `previous` hold the hash of a source, or `default`. `versions/<hash>.mr` is the source, and
//! `versions/<hash>.<build>.mrb` the program that one build of this binary made from it. `problem` says why the active
//! policy failed last.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use cm_core::error::Code;
use cm_core::{Error, Result, text};

use crate::program::{Policy, build_tag};

pub const DEFAULT: &str = "default";

#[derive(Debug, Clone)]
pub struct Versions {
    dir: PathBuf,
}

impl Versions {
    pub fn new(home: &Path) -> Self {
        Self {
            dir: home.join("policy"),
        }
    }

    fn source_file(&self, id: &str) -> PathBuf {
        self.dir.join("versions").join(format!("{id}.mr"))
    }

    fn image_file(&self, id: &str) -> PathBuf {
        self.dir
            .join("versions")
            .join(format!("{id}.{}.mrb", build_tag()))
    }

    /// Every file in `versions` with the hash it belongs to.
    fn files(&self) -> Result<Vec<(String, PathBuf)>> {
        let entries = match fs::read_dir(self.dir.join("versions")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        Ok(entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let (id, _) = name.split_once('.')?;
                (id.len() == 64).then(|| (id.to_owned(), e.path()))
            })
            .collect())
    }

    /// The hash in `active` or `previous`. `None` when nothing was ever written there.
    pub fn pointer(&self, name: &str) -> Result<Option<String>> {
        let text = match fs::read_to_string(self.dir.join(name)) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let id = text.trim();
        let valid = id == DEFAULT || (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()));
        if valid {
            Ok(Some(id.to_owned()))
        } else {
            Err(Error::invalid(format!(
                "{} does not name a version. Run `context-mode-rs policy activate <file>`",
                self.dir.join(name).display()
            )))
        }
    }

    /// Make `id` active and remember the version that was active.
    pub fn switch(&self, id: &str) -> Result<()> {
        self.make_dirs()?;
        // Two activations at once must not mix their pointers.
        let lock = private().open(self.dir.join("lock"))?;
        lock.lock()?;
        let before = self
            .pointer("active")
            .ok()
            .flatten()
            .unwrap_or_else(|| DEFAULT.to_owned());
        if before != id {
            self.write(&self.dir.join("previous"), before.as_bytes())?;
            self.write(&self.dir.join("active"), id.as_bytes())?;
        }
        self.clear_problem();
        Ok(())
    }

    /// The policy with the hash `id`, compiled for this build.
    pub fn load(&self, id: &str) -> Result<Policy> {
        let file = self.source_file(id);
        let source = fs::read_to_string(&file).map_err(|e| {
            Error::new(
                Code::NotFound,
                format!("policy {} is not stored ({e})", short(id)),
            )
        })?;
        if text::sha256_hex(source.as_bytes()) != id {
            return Err(Error::invalid(format!(
                "{} was changed after its activation. Activate it again",
                file.display()
            )));
        }
        let image = fs::read(self.image_file(id)).ok();
        if let Some(policy) = image.and_then(|i| Policy::from_image(&source, &i)) {
            return Ok(policy);
        }
        let policy = Policy::compile(&source)?;
        // Only saves time for the next process.
        let _ = self.keep(&policy);
        Ok(policy)
    }

    /// The very program that made a recording. `digest` is the hash of its image.
    pub fn recorded_program(&self, id: &str, digest: &str) -> Result<std::sync::Arc<morrow::Program>> {
        let built_in = Policy::built_in()?;
        if built_in.id == id && morrow::program_sha256(&built_in.program) == digest {
            return Ok(built_in.program);
        }
        let images = self.files()?.into_iter().filter(|(own, _)| own == id);
        images
            .filter_map(|(_, path)| morrow::load_program(&fs::read(path).ok()?).ok())
            .find(|program| morrow::program_sha256(program) == digest)
            .ok_or_else(|| Error::new(Code::NotFound, format!("program {} is not stored", short(id))))
    }

    /// Store source and program, unless they are already there.
    pub fn keep(&self, policy: &Policy) -> Result<()> {
        let image = self.image_file(&policy.id);
        if image.exists() {
            return Ok(());
        }
        self.make_dirs()?;
        self.write(&self.source_file(&policy.id), policy.source.as_bytes())?;
        self.write(&image, &morrow::encode(&policy.program))
    }

    /// Delete every version that is not in `needed`. Gives the number of versions.
    pub fn prune(&self, needed: &[String]) -> Result<usize> {
        let mut removed = Vec::new();
        for (id, path) in self.files()? {
            if !needed.contains(&id) {
                fs::remove_file(path)?;
                removed.push(id);
            }
        }
        removed.sort();
        removed.dedup();
        Ok(removed.len())
    }

    /// Remember a failure for doctor, which is another process. Losing it must not stop a hook.
    pub fn report_problem(&self, id: &str, problem: &str) {
        let _ = self
            .make_dirs()
            .and_then(|()| self.write(&self.dir.join("problem"), format!("{id} {problem}\n").as_bytes()));
    }

    pub fn problem(&self, id: &str) -> Option<String> {
        let text = fs::read_to_string(self.dir.join("problem")).ok()?;
        Some(text.trim().strip_prefix(id)?.trim().to_owned())
    }

    fn clear_problem(&self) {
        let _ = fs::remove_file(self.dir.join("problem"));
    }

    fn make_dirs(&self) -> Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.dir.join("versions"))?;
        Ok(())
    }

    /// Readers see the old or the new content, never a part.
    fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temporary = self.dir.join(format!(".{}.{number}.tmp", std::process::id()));
        let mut file = private().truncate(true).open(&temporary)?;
        let written = file
            .write_all(content)
            .and_then(|()| file.sync_data())
            .and_then(|()| fs::rename(&temporary, path));
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        written.map_err(Error::from)
    }
}

fn private() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).mode(0o600);
    options
}

/// Enough of a hash for people.
pub fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}
