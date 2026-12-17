//! What doctor shows: a real run, and what it found (SB-10).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use cm_core::RequestCtx;
use cm_core::exec::{ExecRequest, ExitKind, Grant, Language, SandboxStatus, Tier};
use cm_core::text::shell_quote;

use super::{Case, LANDLOCK_UNIX};
use crate::{Sandbox, environment};

const LIMIT: Duration = Duration::from_secs(10);

pub fn probe(sandbox: &Sandbox, ctx: &RequestCtx) -> SandboxStatus {
    let failed = |problem: String| SandboxStatus {
        tier: None,
        details: BTreeMap::new(),
        problem: Some(problem),
    };
    let outside = ctx.project.worktree.parent().unwrap_or(&ctx.project.worktree);
    let outside = outside.join(format!(".context-mode-rs-probe-{}", std::process::id()));
    let request = ExecRequest {
        language: Language::Shell,
        code: script(ctx, &outside),
        file: None,
        source: None,
        timeout: LIMIT,
        network: false,
        write: false,
    };
    let case = match Case::new(sandbox, ctx, &request, Grant::default()) {
        Ok(case) => case,
        Err(e) => return failed(e.message().to_owned()),
    };
    let (outcome, abi) = match case.execute(Instant::now() + LIMIT, &|| ctx.cancel.is_cancelled()) {
        Ok(done) => done,
        Err(e) => return failed(e.message().to_owned()),
    };
    let expected: &[&str] = if case.tier == Tier::None {
        &[]
    } else {
        &["NoNewPrivs:1", "Seccomp:2", "CapEff:0000000000000000"]
    };
    let lines: Vec<_> = outcome.stdout.lines().collect();
    let missing = expected.iter().find(|e| !lines.contains(e)).copied();
    // Inside, the write can succeed in a private home. What counts is whether the host sees it.
    let escaped = std::fs::remove_file(&outside).is_ok();
    let problem = if case.tier == Tier::None {
        None
    } else if escaped {
        Some("files outside the project are writable")
    } else if lines.contains(&LEAK) {
        Some(LEAK)
    } else {
        missing
    };
    let problem =
        problem.or((outcome.exit != ExitKind::Code(0)).then_some("the probe did not run to its end"));
    if let Some(what) = problem {
        return failed(format!(
            "the {} tier failed its check: {what}",
            case.tier.as_str()
        ));
    }
    SandboxStatus {
        tier: Some(case.tier),
        details: details(&case, abi),
        problem: case.facts.problem().filter(|_| case.tier != Tier::Bwrap),
    }
}

const LEAK: &str = "our data directory is readable";

/// Uses only what the shell has built in, because on the `landlock` tier a child cannot read its own `/proc` entry.
fn script(ctx: &RequestCtx, outside: &Path) -> String {
    let data = shell_quote(&ctx.project.home.to_string_lossy());
    let outside = shell_quote(&outside.to_string_lossy());
    format!(
        "while read -r key value; do
case $key in NoNewPrivs:|Seccomp:|CapEff:) echo \"$key$value\";; esac
done </proc/self/status
if (: <{data}) 2>/dev/null; then echo {LEAK}; fi
(: >{outside}) 2>/dev/null
true"
    )
}

fn details(case: &Case<'_>, abi: u8) -> BTreeMap<String, String> {
    let scope = case.facts.scope.as_ref();
    let (memory, processes) = scope.map(super::host::Scope::describe).unwrap_or_default();
    let no_limit = "not limited, because systemd offers no user scope with this controller";
    let namespaces = case.tier == Tier::Bwrap;
    let overlay = case.facts.bwrap.as_ref().is_ok_and(|b| b.overlay);
    let mut out = BTreeMap::new();
    let mut set = |key: &str, value: &str| out.insert(key.to_owned(), value.to_owned());
    set("memory", memory.as_deref().unwrap_or(no_limit));
    set("processes", processes.as_deref().unwrap_or(no_limit));
    let refused = environment::refused(&case.sandbox.config.sandbox.pass_env);
    if refused.is_empty() {
        set("environment", "allowlist");
    } else {
        set(
            "environment",
            &format!("allowlist; never passed: {}", refused.join(", ")),
        );
    }
    if case.tier == Tier::None {
        set("files", "no isolation");
        return out;
    }
    set("system calls", "seccomp filter");
    set(
        "landlock",
        &if abi == 0 {
            "not available".to_owned()
        } else {
            format!("ABI {abi}")
        },
    );
    if namespaces {
        set("files", "mount namespace with an empty home");
        set(
            "worktree",
            if overlay {
                "private copy, changes dropped"
            } else {
                "read-only, because bubblewrap has no working overlay. Use bubblewrap 0.11 or newer"
            },
        );
        set("network", "own namespace, off");
        set("stop", "pid namespace ends with the run");
        if abi < LANDLOCK_UNIX {
            set(
                "unix sockets",
                "refused, because this kernel cannot tell those of the run from those of the host",
            );
        }
    } else {
        set(
            "files",
            "Landlock allowlist. Names and sizes of other files stay visible",
        );
        set("worktree", "read-only");
        set("network", "IPv4, IPv6 and named Unix sockets refused");
        set(
            "stop",
            if scope.is_some() {
                "cgroup"
            } else {
                "process tree, best effort. A process that starts its own session can survive"
            },
        );
    }
    out
}
