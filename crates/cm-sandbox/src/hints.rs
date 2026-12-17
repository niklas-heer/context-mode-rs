//! One-line remarks for a run that failed for a reason that the sandbox knows better than the program (SB-5).

use cm_core::exec::{ExitKind, Grant, Tier};
use cm_core::text::suffix;

/// Only the end of the output is searched.
const WINDOW: usize = 16_384;

const NETWORK: &[&str] = &[
    "could not resolve",
    "couldn't resolve",
    "temporary failure in name resolution",
    "name or service not known",
    "network is unreachable",
    "no address associated with hostname",
    "enotfound",
    "eai_again",
    "enetunreach",
    "econnrefused",
    "connection refused",
    "failedtoopensocket",
    "unable to connect",
    "address family not supported",
    "dial tcp",
    "failed to lookup address",
    "dns error",
];

pub fn notes(exit: ExitKind, stdout: &str, stderr: &str, grant: Grant, tier: Tier) -> Vec<String> {
    if matches!(exit, ExitKind::Code(0)) || matches!(tier, Tier::None) {
        return Vec::new();
    }
    let window = format!("{}\n{}", suffix(stdout, WINDOW), suffix(stderr, WINDOW));
    let lower = window.to_lowercase();
    let mut out = Vec::new();
    if !grant.network && NETWORK.iter().any(|s| lower.contains(s)) {
        out.push(
            "The network is off in this run, also for localhost. Ask with network: true; the user's config must have \
             sandbox.allow_network = true"
                .to_owned(),
        );
    }
    if exit == ExitKind::Code(127)
        && let Some(name) = stderr.lines().rev().find_map(missing_command)
    {
        out.push(format!(
            "{name} is not installed, or its directory is not visible in the sandbox. The user can add it to \
             sandbox.read_only_paths"
        ));
    }
    if lower.contains("read-only file system") {
        out.push(
            "Only the worktree, HOME and TMPDIR are writable. Protected project files stay read-only"
                .to_owned(),
        );
    } else if tier == Tier::Landlock && lower.contains("permission denied") {
        out.push(
            "On the landlock tier only HOME and TMPDIR are writable, and the worktree is read-only"
                .to_owned(),
        );
    }
    out
}

/// `foo` from `bash: line 1: foo: command not found`.
fn missing_command(line: &str) -> Option<&str> {
    let head = line
        .strip_suffix(": command not found")
        .or_else(|| line.strip_suffix(": not found"))?;
    head.rsplit(": ").next().filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sb_5_a_network_failure_is_explained_only_when_the_network_is_off() {
        let run = |exit, network| {
            let grant = Grant {
                network,
                write: false,
            };
            notes(
                exit,
                "",
                "curl: (6) Could not resolve host: x",
                grant,
                Tier::Bwrap,
            )
            .len()
        };
        assert_eq!(run(ExitKind::Code(6), false), 1);
        assert_eq!(run(ExitKind::Code(6), true), 0);
        assert_eq!(run(ExitKind::Code(0), false), 0);
    }

    #[test]
    fn ex_1_a_missing_command_is_named() {
        for line in ["bash: line 1: foo: command not found", "sh: 1: foo: not found"] {
            let notes = notes(ExitKind::Code(127), "", line, Grant::default(), Tier::Bwrap);
            assert!(notes[0].starts_with("foo is not installed"), "{notes:?}");
        }
    }
}
