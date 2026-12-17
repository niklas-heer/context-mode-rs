//! The environment of a run: empty, plus what is listed here (EX-7).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cm_core::adapter::Env;

const PROXY: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

/// Variables that make an interpreter load code.
const INJECTION: &[&str] = &[
    "BASHOPTS",
    "BASH_ENV",
    "ENV",
    "GCONV_PATH",
    "JAVA_TOOL_OPTIONS",
    "NODE_OPTIONS",
    "PERL5DB",
    "PERL5OPT",
    "PROMPT_COMMAND",
    "PYTHONHOME",
    "PYTHONSTARTUP",
    "RUBYOPT",
    "SHELLOPTS",
];

const SECRET_WORDS: &[&str] = &[
    "APIKEY",
    "AUTH",
    "COOKIE",
    "CREDENTIAL",
    "CREDENTIALS",
    "KEY",
    "KEYS",
    "PASS",
    "PASSPHRASE",
    "PASSWD",
    "PASSWORD",
    "PAT",
    "SECRET",
    "SECRETS",
    "TOKEN",
    "TOKENS",
];

/// Where a run finds its private directories.
pub struct Places<'a> {
    pub search: &'a [PathBuf],
    pub home: &'a Path,
    pub tmp: &'a Path,
}

pub fn child_env(env: &Env, pass: &[String], places: &Places<'_>, network: bool) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut set = |name: &str, value: &str| out.insert(name.to_owned(), value.to_owned());
    for name in pass.iter().filter(|n| is_allowed(n)) {
        if let Some(value) = env.var(name) {
            set(name, value);
        }
    }
    let utf8 = |v: &&str| v.to_ascii_lowercase().replace('-', "").ends_with("utf8");
    set("LANG", env.var("LANG").filter(utf8).unwrap_or("C.UTF-8"));
    set("TERM", "dumb");
    if let Some(zone) = env.var("TZ") {
        set("TZ", zone);
    }
    if network {
        for name in PROXY {
            if let Some(value) = env.var(name) {
                set(name, value);
            }
        }
    }
    let path: Vec<_> = places.search.iter().map(|p| p.to_string_lossy()).collect();
    set("PATH", &path.join(":"));
    set("HOME", &places.home.to_string_lossy());
    set("TMPDIR", &places.tmp.to_string_lossy());
    set("PYTHONUTF8", "1");
    // Without these, a plain read of the project leaves changed files that would be reported as dropped.
    set("PYTHONDONTWRITEBYTECODE", "1");
    set("GIT_OPTIONAL_LOCKS", "0");
    out
}

/// Names in `sandbox.pass_env` that are never passed.
pub fn refused(pass: &[String]) -> Vec<&str> {
    pass.iter()
        .filter(|n| !is_allowed(n))
        .map(String::as_str)
        .collect()
}

fn is_allowed(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let valid = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let injects =
        INJECTION.contains(&upper.as_str()) || upper.starts_with("LD_") || upper.starts_with("DYLD_");
    valid && !injects && !upper.split('_').any(|word| SECRET_WORDS.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ex_7_names_that_load_code_or_look_secret_are_refused() {
        let pass: Vec<String> = [
            "NODE_OPTIONS",
            "LD_PRELOAD",
            "BASH_ENV",
            "PYTHONSTARTUP",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "SSH_AUTH_SOCK",
            "A=B",
            "GIT_AUTHOR_NAME",
            "KEYMAP",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(refused(&pass).len(), 8);
        assert!(is_allowed("GIT_AUTHOR_NAME") && is_allowed("KEYMAP"));
    }
}
