//! `write: true` (SB-2, SB-2b). Only the `bwrap` tier has it.

use std::fs;
use std::os::unix::fs::symlink;

use cm_core::error::Code;
use cm_core::exec::{ApprovedExec, ExecRequest, ExitKind, Grant, Language, Runner as _, Tier};
use cm_core::{CancelToken, RequestCtx};

use crate::world::{World, git, request, snapshot};

fn writing(code: &str) -> ExecRequest {
    ExecRequest {
        write: true,
        ..request(Language::Shell, code)
    }
}

#[test]
fn sb_2_changes_persist_and_git_can_commit() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let out = w.write_shell(
        "echo more >>a.txt; git add a.txt && git -c user.name=T -c user.email=t@example.invalid commit -qm second",
    );
    assert_eq!(out.exit, ExitKind::Code(0), "{out:?}");
    assert_eq!(
        fs::read_to_string(w.project.join("a.txt")).unwrap(),
        "alpha\nmore\n"
    );
    assert!(git(&w.project, &["log", "--oneline"]).contains("second"));
    assert_eq!(out.notes, Vec::<String>::new());
    assert_eq!(git(&w.project, &["status", "--short"]), "");
}

#[test]
fn sb_2_sb_2b_protected_paths_cannot_be_changed_or_created() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let sub = w.project.join("pkg/inner");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(w.project.join(".claude")).unwrap();
    fs::write(w.project.join(".claude/settings.json"), "{}").unwrap();
    let before = snapshot(&w.project);
    let code = r"
cd $(git rev-parse --show-toplevel)
try() { eval $1 2>/dev/null && echo CHANGED $1; }
try 'echo x >.git/hooks/pre-commit'
try 'echo x >>.git/config'
try 'git config core.pager evil'
try 'echo x >.git/config.worktree'
try 'echo evil >.git/commondir'
try 'mv .git .git2'
try 'mv .git/hooks .git/hooks2'
try 'mv .git/config .git/config2'
try 'ln .git/config hard'
try 'echo x >.mcp.json'
try 'echo x >.gitmodules'
try 'ln -s /tmp .codex'
try 'mkdir .codex/x'
try 'echo x >.claude/settings.json'
try 'echo x >.claude/new.json'
try 'mv .claude c2'
try 'mv pkg pkg2'
try 'mv pkg/inner pkg/i2'
try 'mkdir -p pkg/inner/.claude/x'
try 'echo x >pkg/inner/.mcp.json'
try 'chmod 777 .git/config'
true
";
    let exec = ApprovedExec::from_gate(
        writing(code),
        Grant {
            network: false,
            write: true,
        },
    );
    let out = w
        .sandbox(Tier::Bwrap)
        .run(&w.ctx_at(&sub), &exec, &CancelToken::new())
        .unwrap();
    assert_eq!(out.stdout, "", "{out:?}");
    // Also no stand-ins stay behind.
    assert_eq!(snapshot(&w.project), before);
}

/// The stand-ins for missing protected paths go away after the run. No process of the run may live to use that.
#[test]
fn sb_2b_a_background_process_cannot_wait_for_the_end_of_the_protection() {
    let mut w = World::new();
    w.env.vars.remove("XDG_RUNTIME_DIR");
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let before = snapshot(&w.project);
    for _ in 0..10 {
        let out = w.write_shell(
            "for i in 1 2 3 4; do setsid sh -c 'while :; do (echo x >.mcp.json; mkdir .codex/x; echo x >.git/commondir) 2>/dev/null; done' & done; echo ok",
        );
        assert_eq!(out.stdout, "ok\n", "{out:?}");
        assert_eq!(snapshot(&w.project), before);
    }
}

#[test]
fn sb_2_the_git_file_of_a_linked_worktree_is_protected() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let tree = w.home.join("work/linked");
    git(&w.project, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    let before = (fs::read(tree.join(".git")).unwrap(), snapshot(&w.project));
    let code = format!(
        "echo 'gitdir: /tmp/evil' >.git; mv .git g; echo x >{}/.git/hooks/post-checkout; echo ok >new.txt; git log --oneline",
        w.project.display()
    );
    let exec = ApprovedExec::from_gate(
        writing(&code),
        Grant {
            network: false,
            write: true,
        },
    );
    let out = w
        .sandbox(Tier::Bwrap)
        .run(&w.ctx_at(&tree), &exec, &CancelToken::new())
        .unwrap();
    assert!(out.stdout.contains("first commit"), "{out:?}");
    assert_eq!(
        (fs::read(tree.join(".git")).unwrap(), snapshot(&w.project)),
        before
    );
    assert!(tree.join("new.txt").exists());
}

#[test]
fn sb_2b_a_protected_symlink_stops_the_run() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    symlink(w.home.join(".claude"), w.project.join(".claude")).unwrap();
    let e = w.try_run(Tier::Bwrap, writing("echo ran >ran")).unwrap_err();
    assert_eq!(e.code, Code::Denied);
    assert!(e.message().contains(".claude is a symlink"), "{e}");
    assert!(!w.project.join("ran").exists());
    assert!(!w.project.join(".codex").exists());
}

#[test]
fn sb_2_changed_files_that_a_host_program_executes_are_named() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    fs::write(w.project.join("Makefile"), "all:\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(60));
    let out = w.write_shell(
        "echo '{}' >package.json; mkdir -p sub/.cargo; echo x >sub/.cargo/config.toml; echo x >plain.txt; touch -d 2001-01-01 package.json; git init -q nested; true",
    );
    let note = &out.notes[0];
    assert!(note.contains("package.json") || note.contains("more"), "{note}");
    assert!(note.contains("nested/.git/"), "{note}");
    assert!(
        !note.contains("Makefile") && !note.contains("plain.txt"),
        "{note}"
    );
    let out = w.write_shell("echo 'all: x' >Makefile");
    assert_eq!(out.notes.len(), 1);
    assert!(out.notes[0].ends_with("may execute: Makefile"), "{out:?}");
}

#[test]
fn sb_8_write_access_needs_the_bwrap_tier() {
    let w = World::new();
    if !w.offers(Tier::Landlock) {
        return;
    }
    let e = w.try_run(Tier::Landlock, writing("echo x >x")).unwrap_err();
    assert_eq!(e.code, Code::NoSandbox);
    assert!(e.message().contains("bubblewrap"), "{e}");
}

#[test]
fn sb_2b_parallel_writers_take_turns() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let before = snapshot(&w.project).len();
    let sandbox = w.sandbox(Tier::Bwrap);
    let ctx: RequestCtx = w.ctx();
    std::thread::scope(|s| {
        for i in 0..4 {
            let (sandbox, ctx) = (&sandbox, &ctx);
            s.spawn(move || {
                let code = format!(
                    "echo x >.mcp.json; mkdir .codex/y; sleep 0.05; echo x >.mcp.json; echo {i} >out{i}; true"
                );
                let exec = ApprovedExec::from_gate(
                    writing(&code),
                    Grant {
                        network: false,
                        write: true,
                    },
                );
                sandbox.run(ctx, &exec, &CancelToken::new()).unwrap();
            });
        }
    });
    assert_eq!(snapshot(&w.project).len(), before + 4);
    assert!(!w.project.join(".mcp.json").exists() && !w.project.join(".codex").exists());
}

#[test]
fn sb_2_configuration_anywhere_in_the_worktree_is_protected() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    for dir in [
        "deep/er/.codex",
        "vendor/lib/.git/hooks",
        "node_modules/x/.vscode",
    ] {
        fs::create_dir_all(w.project.join(dir)).unwrap();
        fs::write(w.project.join(dir).join("file"), "old").unwrap();
    }
    fs::write(w.project.join("deep/.mcp.json"), "{}").unwrap();
    let out = w.write_shell(
        "for f in deep/er/.codex/file deep/er/.codex/new vendor/lib/.git/hooks/file deep/.mcp.json \
         node_modules/x/.vscode/file; do (echo x >$f) 2>/dev/null && echo $f; done
         mkdir -p new/.claude; echo x >new/.claude/settings.json",
    );
    // Nothing reads the settings inside an installed package, and a run may install packages.
    assert_eq!(out.stdout, "node_modules/x/.vscode/file\n", "{out:?}");
    assert!(out.notes[0].contains("new/.claude/settings.json"), "{out:?}");
}

#[test]
fn sb_2b_what_cannot_be_checked_cannot_be_changed() {
    use std::os::unix::fs::PermissionsExt as _;
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let mode = |path: &str, mode| {
        fs::set_permissions(w.project.join(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    let dirs = [("closed", 0o000), ("names-only", 0o444), ("hidden", 0o311)];
    for (dir, bits) in dirs {
        fs::create_dir_all(w.project.join(dir).join("a/.claude")).unwrap();
        fs::write(w.project.join(dir).join("a/.claude/settings.json"), "{}").unwrap();
        mode(dir, bits);
    }
    let out = w.write_shell(
        "for d in closed names-only hidden; do (chmod 755 $d || echo x >$d/a/.claude/settings.json) 2>/dev/null \
         && echo $d; done; echo fine >free",
    );
    for (dir, _) in dirs {
        mode(dir, 0o755);
        let file = w.project.join(dir).join("a/.claude/settings.json");
        assert_eq!(fs::read_to_string(file).unwrap(), "{}", "{dir}");
    }
    assert_eq!((out.stdout.as_str(), out.exit), ("", ExitKind::Code(0)));
    assert!(w.project.join("free").exists());

    // A run that closes a directory behind itself does not go unnoticed.
    let out = w.write_shell("mkdir new; echo x >new/Makefile; chmod 0 new");
    mode("new", 0o755);
    assert!(
        out.notes.iter().any(|n| n.starts_with("Not every changed file")),
        "{out:?}"
    );
}

#[test]
fn sb_2b_a_hard_link_to_git_configuration_outside_stops_the_run() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let tree = w.home.join("linked");
    git(&w.project, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    let run = || {
        let grant = Grant {
            network: false,
            write: true,
        };
        let exec = ApprovedExec::from_gate(writing("true"), grant);
        w.sandbox(Tier::Bwrap)
            .run(&w.ctx_at(&tree), &exec, &CancelToken::new())
    };
    // The store of a package manager looks like this.
    fs::write(w.home.join("store"), "x").unwrap();
    fs::hard_link(w.home.join("store"), tree.join("module.js")).unwrap();
    assert_eq!(run().unwrap().exit, ExitKind::Code(0));

    fs::write(w.project.join(".git/hooks/pre-commit"), "").unwrap();
    for file in ["config", "hooks/pre-commit"] {
        let alias = tree.join("alias");
        fs::hard_link(w.project.join(".git").join(file), &alias).unwrap();
        let e = run().unwrap_err();
        assert_eq!(e.code, Code::Denied);
        assert!(e.message().contains("hard link"), "{e}");
        fs::remove_file(alias).unwrap();
    }
}

#[test]
fn sb_2b_a_hard_link_to_a_protected_file_stops_the_run() {
    for (kept, open) in [
        (".git/config", "copy"),
        (".git/hooks/pre-commit", "copy"),
        ("a/.claude/settings.json", "b"),
    ] {
        let w = World::new();
        if !w.offers(Tier::Bwrap) {
            return;
        }
        let (kept, open) = (w.project.join(kept), w.project.join(open));
        fs::create_dir_all(kept.parent().unwrap()).unwrap();
        if !kept.exists() {
            fs::write(&kept, "").unwrap();
        }
        // A second name outside the worktree is harmless, because the run cannot reach it.
        fs::hard_link(&kept, w.home.join("outside")).unwrap();
        assert_eq!(w.write_shell("true").exit, ExitKind::Code(0));

        fs::hard_link(&kept, &open).unwrap();
        let exec = ApprovedExec::from_gate(
            writing("echo evil >>copy"),
            Grant {
                network: false,
                write: true,
            },
        );
        let e = w
            .sandbox(Tier::Bwrap)
            .run(&w.ctx(), &exec, &CancelToken::new())
            .unwrap_err();
        assert_eq!(e.code, Code::Denied);
        assert!(e.message().contains("hard link"), "{e}");
        assert!(!w.project.join(".mcp.json").exists());
    }
}
