//! A home directory of its own for each test. Nothing here reads the real one.
#![allow(dead_code, reason = "each test file uses a part of it")]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use cm_core::AgentId;
use cm_core::adapter::Env;
use cm_setup::Setup;

pub struct Home {
    _dir: tempfile::TempDir,
    pub path: PathBuf,
    pub setup: Setup,
}

/// Answers every hook with nothing, and `hello` like the real bridge.
const PROGRAM: &str = r#"#!/bin/sh
read -r line
[ "$1" = hook ] || echo '{"v":1,"id":1,"ok":true,"instructions":"","tools":[]}'
"#;

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let binary = path.join("bin/context-mode-rs");
        program(&binary, PROGRAM);
        let env = Env {
            vars: BTreeMap::new(),
            cwd: path.clone(),
            home: path.clone(),
        };
        let home = path.join(".context-mode-rs");
        Self {
            _dir: dir,
            path,
            setup: Setup { env, binary, home },
        }
    }

    pub fn write(&self, name: &str, text: &str) {
        let path = self.path.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path.join(name)).unwrap()
    }

    pub fn install(&self, agent: AgentId) {
        let plan = self.setup.plan(agent).unwrap();
        self.setup.apply(&plan).unwrap();
    }

    pub fn remove(&self, agent: AgentId) {
        let plan = self.setup.plan_removal(agent).unwrap();
        self.setup.apply(&plan).unwrap();
    }

    /// Every file except our own data and the binary.
    pub fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut dirs = vec![self.path.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path == self.setup.home || path == self.path.join("bin") {
                    continue;
                }
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let name = path.strip_prefix(&self.path).unwrap().to_path_buf();
                    out.insert(name, fs::read(&path).unwrap());
                }
            }
        }
        out
    }
}

pub fn program(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
