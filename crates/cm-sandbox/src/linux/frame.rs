//! What the runner tells the init helper. It travels through the helper's standard input, so neither the code nor
//! the environment appears in a process list, and no descriptor can leak into a run that starts at the same time.
//!
//! Layout: length of the JSON as four little-endian bytes, the JSON, the stored source as plain bytes.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct Setup {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    /// Script file to write before the start.
    pub script: Option<(PathBuf, String)>,
    /// File that receives the stored source and becomes standard input.
    pub source: Option<PathBuf>,
    pub source_bytes: u64,
    pub limits: Limits,
    pub landlock: Option<Landlock>,
    pub seccomp: Option<Seccomp>,
    /// Die when the parent dies. Inside a pid namespace this is the job of bubblewrap.
    pub follow_parent: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Limits {
    pub file_bytes: u64,
    pub open_files: u64,
    pub cpu_seconds: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Landlock {
    /// Directories and files to read and execute.
    pub read: Vec<PathBuf>,
    /// Directories and files to change.
    pub write: Vec<PathBuf>,
    /// Refuse TCP and UDP, as far as the kernel can.
    pub no_network: bool,
    /// Fail when the kernel offers less.
    pub min_abi: u8,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Seccomp {
    /// Allow IPv4 and IPv6 sockets.
    pub internet: bool,
    /// Allow Unix sockets with a name.
    pub unix: bool,
    /// Landlock does not cover changes of mode, owner, times and attributes, nor System V IPC. Without a mount
    /// and an IPC namespace they must be refused here.
    pub no_namespaces: bool,
}

pub fn encode(setup: &Setup) -> io::Result<Vec<u8>> {
    let json = serde_json::to_vec(setup)?;
    let len = u32::try_from(json.len()).map_err(io::Error::other)?;
    let mut out = len.to_le_bytes().to_vec();
    out.extend(json);
    Ok(out)
}

pub fn decode(input: &mut impl Read) -> io::Result<(Setup, Vec<u8>)> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let json = take(input, u64::from(u32::from_le_bytes(len)))?;
    let setup: Setup = serde_json::from_slice(&json)?;
    let source = take(input, setup.source_bytes)?;
    Ok((setup, source))
}

fn take(input: &mut impl Read, len: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    input.take(len).read_to_end(&mut out)?;
    if out.len() as u64 == len {
        Ok(out)
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}
