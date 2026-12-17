//! What a run sees of the host, as bubblewrap arguments.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::toolbox::SYSTEM;

/// Files and directories of `/etc` that programs need and that hold no secrets.
pub const ETC: &[&str] = &[
    "/etc/alternatives",
    "/etc/ca-certificates",
    "/etc/crypto-policies",
    "/etc/fonts",
    "/etc/gitconfig",
    "/etc/group",
    "/etc/host.conf",
    "/etc/hosts",
    "/etc/java",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/locale.conf",
    "/etc/localtime",
    "/etc/lsb-release",
    "/etc/mime.types",
    "/etc/nsswitch.conf",
    "/etc/os-release",
    "/etc/passwd",
    "/etc/php",
    "/etc/pki/ca-trust",
    "/etc/pki/tls/certs",
    "/etc/protocols",
    "/etc/services",
    "/etc/ssl/certs",
    "/etc/ssl/cert.pem",
    "/etc/ssl/openssl.cnf",
    "/etc/timezone",
];
/// Only useful with a network.
pub const RESOLVER: &str = "/etc/resolv.conf";

/// Our directory inside the sandbox.
pub const PRIVATE: &str = "/run/context-mode-rs";

#[derive(Debug)]
pub enum Mount {
    ReadOnly(PathBuf),
    Writable(PathBuf),
    /// Writes go to `upper`.
    Overlay {
        lower: PathBuf,
        upper: PathBuf,
        work: PathBuf,
    },
    /// Writes go to memory.
    MemoryOverlay(PathBuf),
    Memory {
        bytes: u64,
        mode: &'static str,
    },
    Link(PathBuf),
}

/// Mounts by destination. A directory is always mounted before what lies inside it.
#[derive(Debug, Default)]
pub struct Plan {
    mounts: Vec<(PathBuf, Mount)>,
}

impl Plan {
    /// A later mount on the same destination wins.
    pub fn add(&mut self, dest: impl Into<PathBuf>, mount: Mount) {
        let dest = dest.into();
        self.mounts.retain(|(d, _)| *d != dest);
        self.mounts.push((dest, mount));
    }

    pub fn read_only(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        self.add(path.clone(), Mount::ReadOnly(path));
    }

    /// System directories and the harmless part of `/etc`.
    pub fn system(&mut self, network: bool) {
        for path in SYSTEM.iter().map(Path::new) {
            match path.symlink_metadata() {
                // `/bin` on merged systems. Links deeper down, as on NixOS, are resolved by the mount.
                Ok(meta) if meta.is_symlink() && path.parent() == Some(Path::new("/")) => {
                    if let Ok(target) = path.read_link() {
                        self.add(path, Mount::Link(target));
                    }
                }
                Ok(_) => self.read_only(path),
                Err(_) => {}
            }
        }
        let resolver = network.then_some(RESOLVER);
        for path in ETC.iter().copied().chain(resolver).map(Path::new) {
            if path.exists() {
                self.read_only(path);
            }
        }
    }

    /// Hide an existing path.
    pub fn hide(&mut self, path: &Path) {
        if path.is_dir() {
            self.add(
                path,
                Mount::Memory {
                    bytes: 4096,
                    mode: "0500",
                },
            );
        } else {
            self.add(path, Mount::ReadOnly(PathBuf::from("/dev/null")));
        }
    }

    pub fn into_args(mut self) -> Vec<OsString> {
        self.mounts.sort_by_key(|(dest, _)| dest.components().count());
        let mut args = Vec::new();
        for (dest, mount) in self.mounts {
            let dest = dest.into_os_string();
            let mut push = |parts: Vec<OsString>| args.extend(parts);
            match mount {
                Mount::ReadOnly(src) => push(vec!["--ro-bind".into(), src.into(), dest]),
                Mount::Writable(src) => push(vec!["--bind".into(), src.into(), dest]),
                Mount::Link(target) => push(vec!["--symlink".into(), target.into(), dest]),
                Mount::MemoryOverlay(lower) => push(vec![
                    "--overlay-src".into(),
                    lower.into(),
                    "--tmp-overlay".into(),
                    dest,
                ]),
                Mount::Overlay { lower, upper, work } => push(vec![
                    "--overlay-src".into(),
                    lower.into(),
                    "--overlay".into(),
                    upper.into(),
                    work.into(),
                    dest,
                ]),
                Mount::Memory { bytes, mode } => push(vec![
                    "--perms".into(),
                    mode.into(),
                    "--size".into(),
                    bytes.to_string().into(),
                    "--tmpfs".into(),
                    dest,
                ]),
            }
        }
        args
    }
}

/// Everything before the mounts. `--disable-userns` needs the explicit `--unshare-user`.
pub fn namespaces(network: bool) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--unshare-user",
        "--unshare-all",
        "--disable-userns",
        "--new-session",
        "--die-with-parent",
        "--cap-drop",
        "ALL",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]
    .map(OsString::from)
    .to_vec();
    if network {
        args.push("--share-net".into());
    }
    args
}
