//! Command lines that `docs/behavior.md` names without giving every flag. Correct them here if the binary differs.

/// One hook event on stdin, the native reply on stdout.
pub fn hook(agent: &str) -> Vec<String> {
    words(&["hook", "--agent", agent])
}

pub fn mcp(agent: &str) -> Vec<String> {
    words(&["mcp", "--agent", agent])
}

pub fn bridge(agent: &str) -> Vec<String> {
    words(&["bridge", "--agent", agent])
}

pub fn doctor(agent: &str) -> Vec<String> {
    words(&["doctor", "--agent", agent])
}

pub fn doctor_fix(agent: &str) -> Vec<String> {
    words(&["doctor", "--agent", agent, "--fix"])
}

/// Adds our entries for `agents` without asking.
pub fn setup(agents: &[&str]) -> Vec<String> {
    words(&["setup", "--yes", "--agents", &agents.join(",")])
}

pub fn remove(agents: &[&str]) -> Vec<String> {
    words(&["setup", "--remove", "--yes", "--agents", &agents.join(",")])
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| (*w).to_owned()).collect()
}
