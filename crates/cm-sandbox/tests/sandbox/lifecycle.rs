//! Limits and the end of a run (EX-6, EX-9, MC-7, SB-6, SB-9, SB-10).

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use cm_core::consts::CAPTURE_MAX;
use cm_core::error::Code;
use cm_core::exec::{ApprovedExec, ExecRequest, ExitKind, Grant, Language, Runner as _, Tier};
use cm_core::{CancelToken, Error};

use crate::world::{TIERS, World, request};

/// Processes on the host whose command line contains `mark`.
fn survivors(mark: &str) -> usize {
    command_lines(mark).count()
}

fn command_lines(mark: &str) -> impl Iterator<Item = String> {
    let entries = fs::read_dir("/proc").unwrap().flatten();
    entries
        .filter_map(|e| fs::read(e.path().join("cmdline")).ok())
        .map(|line| String::from_utf8_lossy(&line).into_owned())
        .filter(move |line| line.contains(mark))
}

/// Ignores SIGTERM, leaves the session, detaches twice, and keeps the output open.
fn stubborn(mark: &str) -> String {
    format!(
        "trap '' TERM INT HUP
         for i in 1 2 3; do setsid bash -c 'trap \"\" TERM; (setsid sleep 300.{mark} &) ; sleep 300.{mark}' & done
         echo started
         sleep 300.{mark}"
    )
}

#[test]
fn ex_6_a_timeout_kills_the_whole_tree() {
    let w = World::new();
    for (i, tier) in TIERS.into_iter().enumerate() {
        if !w.offers(tier) {
            continue;
        }
        let mark = format!("{}1{i}", std::process::id());
        let out = w.run(
            tier,
            ExecRequest {
                timeout: Duration::from_millis(800),
                ..request(Language::Shell, &stubborn(&mark))
            },
        );
        assert_eq!(out.exit, ExitKind::Timeout);
        assert_eq!(out.stdout, "started\n", "{out:?}");
        assert!(
            out.elapsed < Duration::from_millis(1800),
            "{tier:?}: {:?}",
            out.elapsed
        );
        assert_eq!(survivors(&mark), 0, "{tier:?}");
    }
}

#[test]
fn mc_7_a_cancel_kills_within_a_second_also_without_a_cgroup() {
    for with_systemd in [true, false] {
        let mut w = World::new();
        if !with_systemd {
            w.env.vars.remove("XDG_RUNTIME_DIR");
        }
        for (i, tier) in TIERS.into_iter().enumerate() {
            if !w.offers(tier) {
                continue;
            }
            let mark = format!("{}2{i}{}", std::process::id(), u8::from(with_systemd));
            let exec = ApprovedExec::from_gate(request(Language::Shell, &stubborn(&mark)), Grant::default());
            let cancel = CancelToken::new();
            let sandbox = w.sandbox(tier);
            let (out, after) = std::thread::scope(|s| {
                let run = s.spawn(|| sandbox.run(&w.ctx(), &exec, &cancel).unwrap());
                let limit = Instant::now() + Duration::from_secs(20);
                // Three sessions, three more that they started, and the last command.
                while command_lines(&mark).filter(|l| l.starts_with("sleep")).count() < 7 {
                    assert!(Instant::now() < limit, "{tier:?}: the run never started");
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.cancel();
                let at = Instant::now();
                (run.join().unwrap(), at.elapsed())
            });
            assert_eq!(out.exit, ExitKind::Cancelled);
            assert!(after < Duration::from_secs(1), "{tier:?}: {after:?}");
            assert_eq!(survivors(&mark), 0, "{tier:?} systemd: {with_systemd}");
        }
    }
}

#[test]
fn ex_6_background_processes_end_with_the_run() {
    let w = World::new();
    for (i, tier) in TIERS.into_iter().enumerate() {
        if !w.offers(tier) {
            continue;
        }
        let mark = format!("{}3{i}", std::process::id());
        let out = w.shell(tier, &format!("setsid sleep 300.{mark} & sleep 0.1; echo done"));
        assert_eq!(
            (out.exit, out.stdout.as_str()),
            (ExitKind::Code(0), "done\n"),
            "{out:?}"
        );
        assert!(out.elapsed < Duration::from_secs(2), "{:?}", out.elapsed);
        assert_eq!(survivors(&mark), 0, "{tier:?}");
    }
}

#[test]
fn ex_6_a_time_outside_the_range_is_an_argument_error() {
    let w = World::new();
    for timeout in [Duration::ZERO, Duration::from_millis(600_001)] {
        let e = w.try_run(
            Tier::Bwrap,
            ExecRequest {
                timeout,
                ..request(Language::Shell, "true")
            },
        );
        assert_eq!(e.unwrap_err().code, Code::InvalidArgs);
    }
}

#[test]
fn ex_9_a_deleted_working_directory_is_one_clear_line() {
    let w = World::new();
    let ctx = w.ctx();
    fs::rename(&w.project, w.home.join("gone")).unwrap();
    let exec = ApprovedExec::from_gate(request(Language::Shell, "ls"), Grant::default());
    let e: Error = w
        .sandbox(Tier::Bwrap)
        .run(&ctx, &exec, &CancelToken::new())
        .unwrap_err();
    assert!(
        e.message().contains("was deleted") && !e.message().contains('\n'),
        "{e}"
    );
}

#[test]
fn capture_max_stops_a_flood_and_keeps_what_came() {
    let w = World::new();
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let out = w.shell(tier, "yes & yes >&2");
        assert_eq!(out.exit, ExitKind::OutputLimit, "{tier:?}");
        // The first line on standard error is ours and is removed.
        let len = out.stdout.len() + out.stderr.len();
        assert!((CAPTURE_MAX - 64..=CAPTURE_MAX).contains(&len), "{len}");
        assert!(!out.stdout.is_empty() && !out.stderr.is_empty());
    }
}

#[test]
fn sb_6_a_fork_bomb_stays_in_its_cgroup() {
    let mut w = World::new();
    w.config.sandbox.max_processes = 64;
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let limited = w.sandbox(tier).probe(&w.ctx()).details["processes"].starts_with("cgroup");
        if !limited {
            eprintln!("SKIPPED: no process limit here");
            return;
        }
        let out = w.run(
            tier,
            ExecRequest {
                timeout: Duration::from_millis(1500),
                ..request(Language::Shell, "b() { b | b & }; b; sleep 60")
            },
        );
        // The bomb can also leave no process for the last command.
        assert!(!matches!(out.exit, ExitKind::Code(0)), "{out:?}");
        assert!(
            out.stderr.contains("Resource temporarily unavailable"),
            "{tier:?}"
        );
        assert!(out.elapsed < Duration::from_secs(3), "{:?}", out.elapsed);
    }
}

#[test]
fn sb_6_memory_and_file_size_are_limited() {
    let mut w = World::new();
    w.config.sandbox.memory_mb = 200;
    for tier in TIERS {
        if !w.offers(tier) || !w.has(Language::Python) {
            continue;
        }
        if !w.sandbox(tier).probe(&w.ctx()).details["memory"].starts_with("cgroup") {
            eprintln!("SKIPPED: no memory limit here");
            return;
        }
        let out = w.run(
            tier,
            request(Language::Python, "x = bytearray(600 << 20); print('alive')"),
        );
        assert_eq!(out.stdout, "", "{tier:?}");
        assert!(
            out.notes.iter().any(|n| n.contains("memory limit of 200 MiB")),
            "{tier:?}: {out:?}"
        );
        // One gigabyte, without writing it.
        let out = w.shell(
            tier,
            "truncate -s 1G ~/big; echo $?; ls -s ~/big 2>/dev/null | cut -d' ' -f1",
        );
        assert!(!out.stdout.starts_with("0\n"), "{tier:?}: {out:?}");
    }
}

#[test]
fn sb_9_without_a_tier_the_run_is_refused_unless_the_user_allows_it() {
    let mut w = World::new();
    let e = w
        .try_run(Tier::None, request(Language::Shell, "echo ran"))
        .unwrap_err();
    assert_eq!(e.code, Code::NoSandbox);
    assert!(!e.message().contains('\n'));
    w.config.sandbox.allow_unconfined = true;
    let out = w.shell(Tier::None, "echo ran; echo x >made; ls -A ~");
    assert_eq!((out.tier, out.stdout.as_str()), (Tier::None, "ran\n"), "{out:?}");
    assert!(out.notes[0].contains("no isolation"), "{out:?}");
    assert!(w.project.join("made").exists());
}

#[test]
fn sb_10_the_probe_names_the_tier_and_what_holds() {
    let mut w = World::new();
    w.config.sandbox.pass_env = vec!["GITHUB_TOKEN".to_owned()];
    for tier in TIERS {
        let status = w.sandbox(tier).probe(&w.ctx());
        eprintln!("{status:#?}");
        if status.tier.is_none() {
            assert!(status.problem.is_some_and(|p| !p.contains('\n')));
            continue;
        }
        assert_eq!(status.tier, Some(tier));
        assert!(status.details["environment"].contains("GITHUB_TOKEN"));
        for key in [
            "files",
            "landlock",
            "memory",
            "network",
            "processes",
            "stop",
            "system calls",
            "worktree",
        ] {
            assert!(status.details.contains_key(key), "{key}");
        }
    }
    assert!(!w.home.join("work").join(".context-mode-rs-probe").exists());
}

fn scratch_dirs(data: &Path) -> Vec<String> {
    let entries = fs::read_dir(data.join("sandbox")).into_iter().flatten().flatten();
    entries
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("run-"))
        .collect()
}

#[test]
fn sb_2_scratch_directories_are_removed_also_after_a_crash() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    w.shell(
        Tier::Bwrap,
        "mkdir -p locked/in; echo x >locked/in/x; chmod 000 locked/in locked",
    );
    assert_eq!(scratch_dirs(&w.data), Vec::<String>::new());

    // What a killed server leaves: a directory, a free lock, and stand-ins in the worktree.
    let dead = w.data.join("sandbox/run-dead");
    fs::create_dir_all(dead.join("tree-upper")).unwrap();
    fs::write(dead.join("lock"), "").unwrap();
    fs::write(w.project.join(".mcp.json"), "{}").unwrap();
    fs::write(w.project.join("opencode.json"), "edited since").unwrap();
    fs::create_dir(w.project.join(".codex")).unwrap();
    let path = |p: &str| w.project.join(p).display().to_string();
    let journal = format!(
        r#"{{"lock":"{}","files":[["{}","{{}}"],["{}","{{}}"]],"dirs":["{}"]}}"#,
        w.data.join("sandbox/write-x.lock").display(),
        path(".mcp.json"),
        path("opencode.json"),
        path(".codex")
    );
    fs::write(dead.join("placeholders.json"), journal).unwrap();
    // The next process cleans up before its first run.
    w.shell(Tier::Bwrap, "true");
    assert_eq!(scratch_dirs(&w.data), Vec::<String>::new());
    assert!(!w.project.join(".mcp.json").exists() && !w.project.join(".codex").exists());
    assert!(w.project.join("opencode.json").exists());
}
