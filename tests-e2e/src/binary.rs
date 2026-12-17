//! Finds the binary under test.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::SystemTime;

pub const NAME: &str = "context-mode-rs";

/// `CMRS_BIN`, or the binary in the target directory that holds this test executable. It is built when it is missing
/// or older than the sources, so `cargo test -p tests-e2e` never tests an old build.
pub fn path() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| match std::env::var_os("CMRS_BIN") {
        Some(given) => PathBuf::from(given)
            .canonicalize()
            .expect("CMRS_BIN names no file"),
        None => in_target_dir(),
    })
}

fn in_target_dir() -> PathBuf {
    // <target>[/<triple>]/<profile>/deps/<test>, since Cargo 1.100 <target>[/<triple>]/<profile>/build/…/<test>
    let test = std::env::current_exe().unwrap();
    let profile_dir = test
        .ancestors()
        .find(|d| d.ends_with("deps") || d.ends_with("build"))
        .and_then(Path::parent)
        .expect("the test is not in a target directory. Set CMRS_BIN")
        .to_path_buf();
    let parent = profile_dir.parent().unwrap();
    let triple = (!parent.join("CACHEDIR.TAG").exists())
        .then(|| parent.file_name())
        .flatten();
    let target_dir = if triple.is_some() {
        parent.parent().unwrap()
    } else {
        parent
    };
    let binary = profile_dir.join(NAME);
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();

    if modified(&binary) < newest_source(workspace) {
        let profile = match profile_dir.file_name().and_then(|n| n.to_str()) {
            Some("debug") | None => "dev".to_owned(),
            Some(name) => name.to_owned(),
        };
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = Command::new(cargo)
            .current_dir(workspace)
            .args([
                "build",
                "--quiet",
                "-p",
                "cm-cli",
                "--profile",
                &profile,
                "--target-dir",
            ])
            .arg(target_dir)
            .args(triple.iter().flat_map(|t| [std::ffi::OsStr::new("--target"), t]))
            .stdin(Stdio::null())
            .status()
            .expect("cargo cannot be started. Build the binary and set CMRS_BIN");
        assert!(status.success(), "the build of cm-cli failed");
    }
    assert!(binary.is_file(), "{} was not built", binary.display());
    binary
}

fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

fn newest_source(workspace: &Path) -> Option<SystemTime> {
    let mut newest = modified(&workspace.join("Cargo.toml"));
    let mut open = vec![workspace.join("crates")];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                open.push(path);
            } else {
                newest = newest.max(modified(&path));
            }
        }
    }
    newest
}
