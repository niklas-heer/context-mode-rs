//! How each interpreter is started.

use std::path::{Path, PathBuf};

use cm_core::exec::Language;

/// Longer code goes into a file, because Linux limits one argument to 128 KiB.
const INLINE_MAX: usize = 100_000;

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub args: Vec<String>,
    /// File to write before the start, with its content.
    pub script: Option<(PathBuf, String)>,
    pub env: Vec<(&'static str, String)>,
}

impl Invocation {
    /// `dir` is the private directory for a script file. Code is passed inline where the interpreter then resolves
    /// imports from the working directory.
    pub fn new(language: Language, program: &Path, code: &str, dir: &Path, cwd: &Path) -> Self {
        let name = program.file_name().unwrap_or_default().to_string_lossy();
        let inline = code.len() <= INLINE_MAX;
        let text = |parts: &[&str]| parts.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let file = |before: &[&str], file: &str, content: String| {
            let path = dir.join(file);
            let mut args = text(before);
            args.push(path.to_string_lossy().into_owned());
            Self {
                args,
                script: Some((path, content)),
                env: Vec::new(),
            }
        };
        let eval = |args: &[&str]| Self {
            args: text(args),
            script: None,
            env: Vec::new(),
        };
        let code_file = |before: &[&str], name: &str| file(before, name, code.to_owned());
        match (language, &*name) {
            (Language::Shell | Language::Python, _) if inline => eval(&["-c", code]),
            (Language::Shell, _) => code_file(&[], "main.sh"),
            (Language::Python, _) => Self {
                env: vec![("PYTHONPATH", cwd.to_string_lossy().into_owned())],
                ..code_file(&[], "main.py")
            },
            (Language::Javascript, "deno") if inline => eval(&["eval", code]),
            (Language::Typescript, "deno") if inline => eval(&["eval", "--ext=ts", code]),
            (Language::Javascript | Language::Typescript, _) if inline => eval(&["-e", code]),
            (Language::Javascript | Language::Typescript, "deno") => code_file(&["run", "-A"], "main.ts"),
            (Language::Javascript, _) => Self {
                env: vec![(
                    "NODE_PATH",
                    cwd.join("node_modules").to_string_lossy().into_owned(),
                )],
                ..code_file(&[], "main.js")
            },
            (Language::Typescript, _) => code_file(&[], "main.ts"),
            (Language::Powershell, _) => {
                code_file(&["-NoLogo", "-NoProfile", "-NonInteractive", "-File"], "main.ps1")
            }
            (Language::Ruby, _) => code_file(&[], "main.rb"),
            (Language::Perl, _) => code_file(&[], "main.pl"),
            (Language::Go, _) => Self {
                env: vec![("GOTOOLCHAIN", "local".to_owned())],
                ..code_file(&["run"], "main.go")
            },
            (Language::Php, _) if code.trim_start().starts_with("<?") => code_file(&[], "main.php"),
            (Language::Php, _) => file(&[], "main.php", format!("<?php\n{code}")),
            (Language::Lua | Language::Morrow, _) => code_file(&[], "main.lua"),
        }
    }
}
