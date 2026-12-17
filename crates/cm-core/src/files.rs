//! Reading small files that a repository may have put there.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;

/// Far above any settings file.
const MOST: u64 = 4 * 1_048_576;

/// Open a regular file, and nothing else. A named pipe or a device would block or never end, and a hook must do neither.
///
/// The check is on the open file, because the name could lead somewhere else a moment later.
pub fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // Without this flag, opening a pipe waits for a writer.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "it is not a regular file",
        ))
    }
}

/// Open a regular file whose path was resolved and checked before. An error when a link in any part of the path leads
/// somewhere else by now.
pub fn open_resolved(path: &Path) -> io::Result<File> {
    let file = open_regular(path)?;
    if is_at(&file, path)? {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "it changed while it was opened",
        ))
    }
}

/// The kernel knows the path of an open file.
#[cfg(target_os = "linux")]
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::fd::AsRawFd as _;
    let link = format!("/proc/self/fd/{}", file.as_raw_fd());
    Ok(std::fs::read_link(link)? == path)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let (open, named) = (file.metadata()?, path.symlink_metadata()?);
    Ok(path.canonicalize()? == path && (open.dev(), open.ino()) == (named.dev(), named.ino()))
}

#[cfg(not(unix))]
fn is_at(_: &File, path: &Path) -> io::Result<bool> {
    Ok(path.canonicalize()? == path)
}

/// The text of a small regular file.
pub fn read_text(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    open_regular(path)?.take(MOST + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MOST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "it is larger than 4 MiB",
        ));
    }
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Between the check of a path and the reading of the file, a program may put a link in its place.
    #[test]
    fn a_checked_path_must_still_lead_to_the_same_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["allowed", "private"] {
            std::fs::create_dir(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("file"), name).unwrap();
        }
        let checked = root.join("allowed/file");
        assert!(open_resolved(&checked).is_ok());
        std::fs::rename(root.join("allowed"), root.join("moved")).unwrap();
        std::os::unix::fs::symlink(root.join("private"), root.join("allowed")).unwrap();
        assert!(open_regular(&checked).is_ok());
        assert!(open_resolved(&checked).is_err());
    }

    /// A checkout could make every hook of the project wait for ever.
    #[test]
    fn only_small_regular_files_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("settings"), "a = 1").unwrap();
        assert_eq!(read_text(&path("settings")).unwrap(), "a = 1");

        let made = std::process::Command::new("mkfifo").arg(path("pipe")).status();
        assert!(made.unwrap().success());
        for (name, kind) in [
            ("pipe", io::ErrorKind::InvalidInput),
            ("", io::ErrorKind::InvalidInput),
            ("missing", io::ErrorKind::NotFound),
        ] {
            assert_eq!(read_text(&path(name)).unwrap_err().kind(), kind, "{name}");
        }
        std::fs::write(path("large"), vec![b' '; 5 * 1_048_576]).unwrap();
        assert_eq!(
            read_text(&path("large")).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
