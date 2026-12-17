//! Reading small files that a repository may have put there.

use std::io::{self, Read as _};
use std::path::Path;

/// Far above any settings file.
const MOST: u64 = 4 * 1_048_576;

/// The text of a regular file. A named pipe or a device would block or never end, and a hook must do neither.
pub fn read_text(path: &Path) -> io::Result<String> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "it is not a regular file",
        ));
    }
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MOST + 1)
        .read_to_string(&mut text)?;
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
