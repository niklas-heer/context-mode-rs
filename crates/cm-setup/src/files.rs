//! Writing several files so that either all of them change or none (SU-1, SU-4).

use std::fs::{self, File};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use cm_core::consts::NAME;
use cm_core::{Error, Result};

/// The text of a file. `None` when there is none.
pub fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(at(path, &e)),
    }
}

/// Held while files change. Other runs of `setup` wait.
pub fn lock(dir: &Path) -> Result<File> {
    make_private_dir(dir)?;
    let path = dir.join("lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| at(&path, &e))?;
    file.lock().map_err(|e| at(&path, &e))?;
    Ok(file)
}

pub fn make_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir).map_err(|e| at(dir, &e))
}

/// Files that were changed, with what they held before. Dropping it without [`Changes::keep`] restores them.
#[derive(Default)]
pub struct Changes {
    files: Vec<(PathBuf, Option<String>)>,
    made_dirs: Vec<PathBuf>,
}

impl Changes {
    /// Put `after` in place of `before`. Fails when the file holds something else by now.
    pub fn write(&mut self, path: &Path, before: Option<&str>, after: Option<&str>) -> Result<()> {
        if read(path)?.as_deref() != before {
            return Err(Error::invalid(format!(
                "{} was changed by another program in the meantime. Run the command again",
                path.display()
            )));
        }
        if after.is_some() {
            self.make_parents(path)?;
        }
        put(path, after)?;
        self.files.push((path.to_path_buf(), before.map(str::to_owned)));
        if read(path)?.as_deref() != after {
            return Err(Error::internal(format!(
                "{} does not hold what was written",
                path.display()
            )));
        }
        Ok(())
    }

    /// Accept the changes, and remove directories of ours that are empty now.
    pub fn keep(mut self) {
        for (path, _) in std::mem::take(&mut self.files) {
            let ours = |dir: &&Path| dir.components().any(|c| c.as_os_str() == NAME);
            for dir in path.ancestors().skip(1).take_while(ours) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
        self.made_dirs.clear();
    }

    fn make_parents(&mut self, path: &Path) -> Result<()> {
        let missing: Vec<_> = path.ancestors().skip(1).take_while(|d| !d.exists()).collect();
        for dir in missing.into_iter().rev() {
            fs::create_dir(dir).map_err(|e| at(dir, &e))?;
            self.made_dirs.push(dir.to_path_buf());
        }
        Ok(())
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        // Best effort: the error that led here is the one to report.
        for (path, before) in self.files.drain(..).rev() {
            let _ = put(&path, before.as_deref());
        }
        for dir in self.made_dirs.drain(..).rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// Replace the file in one step. A link stays a link, and the mode stays.
fn put(path: &Path, text: Option<&str>) -> Result<()> {
    let Some(text) = text else {
        return fs::remove_file(path).map_err(|e| at(path, &e));
    };
    let real = if path.is_symlink() {
        path.canonicalize().map_err(|e| at(path, &e))?
    } else {
        path.to_path_buf()
    };
    let dir = real
        .parent()
        .ok_or_else(|| Error::internal("a file needs a directory"))?;
    let mut temp = tempfile::Builder::new()
        .prefix(".context-mode-rs-")
        .tempfile_in(dir)
        .map_err(|e| at(dir, &e))?;
    temp.write_all(text.as_bytes()).map_err(|e| at(&real, &e))?;
    if let Ok(meta) = fs::metadata(&real) {
        temp.as_file()
            .set_permissions(meta.permissions())
            .map_err(|e| at(&real, &e))?;
    }
    temp.as_file().sync_all().map_err(|e| at(&real, &e))?;
    temp.persist(&real).map_err(|e| at(&real, &e.error))?;
    Ok(())
}

fn at(path: &Path, e: &std::io::Error) -> Error {
    Error::new(cm_core::error::Code::Io, format!("{}: {e}", path.display()))
}
