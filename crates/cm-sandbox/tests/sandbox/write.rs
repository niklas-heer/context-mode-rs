//! `write: true` (SB-2, SB-2b). Only the `bwrap` tier has it.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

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

fn try_writing(w: &World, cwd: &Path, code: &str) -> cm_core::Result<cm_core::exec::ExecOutcome> {
    let grant = Grant {
        network: false,
        write: true,
    };
    w.sandbox(Tier::Bwrap).run(
        &w.ctx_at(cwd),
        &ApprovedExec::from_gate(writing(code), grant),
        &CancelToken::new(),
    )
}

#[test]
fn sb_2b_a_directory_that_cannot_be_checked_stops_the_run() {
    use std::os::unix::fs::PermissionsExt as _;
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let mode = |path: &str, mode| {
        fs::set_permissions(w.project.join(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    fs::create_dir_all(w.project.join("dir/a/.claude")).unwrap();
    fs::write(w.project.join("dir/a/.claude/settings.json"), "{}").unwrap();
    for bits in [0o000, 0o444, 0o311] {
        mode("dir", bits);
        let e = try_writing(&w, &w.project, "true").unwrap_err();
        mode("dir", 0o755);
        assert_eq!(e.code, Code::Denied, "{bits:o}");
        assert!(e.message().contains("/dir cannot be checked"), "{e}");
    }
    // A run that closes a directory behind itself does not go unnoticed.
    let out = w.write_shell("mkdir new; echo x >new/Makefile; chmod 0 new");
    mode("new", 0o755);
    assert!(
        out.notes.iter().any(|n| n.starts_with("Not every changed file")),
        "{out:?}"
    );
}

#[test]
fn sb_2b_what_a_protected_link_leads_to_is_protected() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let tree = w.home.join("linked");
    git(&w.project, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    for root in [&w.project, &tree] {
        for dir in ["tools/git", "shared/skill/deep", ".claude/skills", ".claude/sub"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("tools/git/check"), "old").unwrap();
        fs::write(root.join("shared/skill/deep/SKILL.md"), "old").unwrap();
        symlink("../../shared/skill", root.join(".claude/skills/skill")).unwrap();
        symlink(
            "../../shared/skill/deep/SKILL.md",
            root.join(".claude/skills/one"),
        )
        .unwrap();
        symlink("../sub", root.join(".claude/skills/own")).unwrap();
    }
    let hooks = w.project.join(".git/hooks");
    symlink("../../tools/git/check", hooks.join("pre-commit")).unwrap();
    symlink(tree.join("tools/git/check"), hooks.join("pre-push")).unwrap();
    for root in [&w.project, &tree] {
        for cwd in [root.clone(), root.join(".claude/sub")] {
            let code = format!(
                "cd '{}'; for f in tools/git/check shared/skill/deep/SKILL.md shared/skill/new .claude/sub/new; do \
                 (echo x >$f) 2>/dev/null && echo $f; done
                 for d in tools tools/git shared shared/skill; do mv $d moved 2>/dev/null && echo $d; done
                 echo fine >tools/other",
                root.display()
            );
            let out = try_writing(&w, &cwd, &code).unwrap();
            assert_eq!(
                (out.stdout.as_str(), out.exit),
                ("", ExitKind::Code(0)),
                "{}: {}",
                cwd.display(),
                out.stderr
            );
            assert!(root.join("tools/other").exists());
        }
    }
    // Where the mounts would not hold, nothing runs: a missing file, and a link on the way.
    symlink("tools", w.project.join("way")).unwrap();
    for target in ["../../tools/missing", "../../way/git/check"] {
        let link = hooks.join("commit-msg");
        symlink(target, &link).unwrap();
        let e = try_writing(&w, &w.project, "true").unwrap_err();
        assert!(e.message().contains("commit-msg is a link"), "{e}");
        fs::remove_file(link).unwrap();
    }
}

#[test]
fn sb_2b_a_git_directory_with_another_name_is_read_only() {
    for place in ["", "nested"] {
        let w = World::new();
        if !w.offers(Tier::Bwrap) {
            return;
        }
        let tree = w.home.join("tree");
        let checkout = tree.join(place);
        fs::create_dir_all(checkout.join("deep")).unwrap();
        git(&checkout, &["init", "-q", "--separate-git-dir=deep/metadata"]);
        let config = checkout.join("deep/metadata/config");
        let before = fs::read(&config).unwrap();

        let code = "echo x >open; cd deep && mv metadata other; echo x >>metadata/config; echo x >metadata/hooks/pre-commit; cd ..; \
                    mv deep away; true";
        let code = format!("cd ./{place}; {code}");
        assert_eq!(try_writing(&w, &tree, &code).unwrap().exit, ExitKind::Code(0));
        assert!(checkout.join("open").exists());
        assert_eq!(fs::read(&config).unwrap(), before);
        assert!(!checkout.join("deep/metadata/hooks/pre-commit").exists());

        let alias = tree.join("alias");
        fs::hard_link(&config, &alias).unwrap();
        let e = try_writing(&w, &tree, "true").unwrap_err();
        assert!(e.message().contains("hard link"), "{e}");
        fs::remove_file(alias).unwrap();

        // The run could create a missing directory, and change a link on the way.
        symlink("deep", checkout.join("way")).unwrap();
        for target in ["missing", "way/metadata", "."] {
            fs::write(checkout.join(".git"), format!("gitdir: {target}\n")).unwrap();
            if target == "." && !place.is_empty() {
                continue;
            }
            let e = try_writing(&w, &tree, "true").unwrap_err();
            assert!(e.message().contains(".git leads to a place"), "{e}");
        }
        // What lies outside cannot be created by the run.
        fs::write(checkout.join(".git"), "gitdir: /missing/place\n").unwrap();
        assert_eq!(try_writing(&w, &tree, "true").unwrap().exit, ExitKind::Code(0));
    }
}

#[test]
fn sb_2b_a_hard_link_to_git_configuration_outside_stops_the_run() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let tree = w.home.join("linked");
    git(&w.project, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    let run = || try_writing(&w, &tree, "true");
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
