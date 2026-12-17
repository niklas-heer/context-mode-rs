use std::fs;

use cm_core::error::Code;
use cm_core::exec::{ExecRequest, ExitKind, Language, Tier};

use crate::world::{TIERS, World, git, request};

#[test]
fn ex_1_sb_4_common_runtimes_work_on_both_tiers() {
    let w = World::new();
    let cases = [
        (
            Language::Shell,
            "pwd; cat a.txt src/b.txt | wc -l; echo $((6*7)) <(true) >/dev/null; echo $((6*7))",
            "42\n",
        ),
        (
            Language::Python,
            "import json,ssl,hashlib,subprocess,tempfile\nopen(tempfile.mktemp(),'w').write('x')\nprint(json.dumps(subprocess.check_output(['cat','a.txt'],text=True)))",
            "\"alpha\\n\"\n",
        ),
        (
            Language::Javascript,
            "const cp=require('child_process');const fs=require('fs');console.log(cp.execSync('cat a.txt').toString().trim()+fs.readFileSync('src/b.txt','utf8').trim())",
            "alphabeta\n",
        ),
        (
            Language::Typescript,
            "const n: number = 40; console.log(n + 2)",
            "42\n",
        ),
        (
            Language::Perl,
            "open(F,'<a.txt'); print uc(<F>); print <DATA>;\n__DATA__\nend\n",
            "ALPHA\nend\n",
        ),
        (Language::Ruby, "puts File.read('a.txt').upcase", "ALPHA\n"),
        (
            Language::Go,
            "package main\nimport (\"fmt\";\"os\")\nfunc main() { b, _ := os.ReadFile(\"a.txt\"); fmt.Print(string(b)) }",
            "alpha\n",
        ),
        (
            Language::Php,
            "echo strtoupper(file_get_contents('a.txt'));",
            "ALPHA\n",
        ),
        (Language::Lua, "print(io.open('a.txt'):read())", "alpha\n"),
        (Language::Powershell, "Get-Content a.txt", "alpha\n"),
    ];
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        for (language, code, want) in &cases {
            if !w.has(*language) {
                continue;
            }
            let out = w.run(tier, request(*language, code));
            assert_eq!(out.exit, ExitKind::Code(0), "{tier:?} {language:?}: {out:?}");
            assert!(out.stdout.ends_with(want), "{tier:?} {language:?}: {out:?}");
            assert_eq!(out.tier, tier);
            assert_eq!(out.stderr, "", "{tier:?} {language:?}");
        }
    }
}

#[test]
fn ex_1_git_works_in_a_repository_and_in_a_linked_worktree() {
    let w = World::new();
    let tree = w.home.join("work/app-linked");
    git(&w.project, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        for dir in [&w.project, &tree] {
            let exec = cm_core::exec::ApprovedExec::from_gate(
                request(
                    Language::Shell,
                    "git log --oneline; git status --short; git diff | cat",
                ),
                cm_core::exec::Grant::default(),
            );
            let out = cm_core::exec::Runner::run(
                &w.sandbox(tier),
                &w.ctx_at(dir),
                &exec,
                &cm_core::CancelToken::new(),
            )
            .unwrap();
            assert!(out.stdout.contains("first commit"), "{out:?}");
            assert_eq!(out.stdout.lines().count(), 1, "{out:?}");
            assert_eq!(out.stderr, "");
            assert_eq!(out.notes, Vec::<String>::new(), "{tier:?}");
        }
    }
}

#[test]
fn ex_1_code_longer_than_one_argument_runs() {
    let w = World::new();
    let padding = "# padding\n".repeat(20_000);
    for (language, code) in [
        (Language::Shell, format!("{padding}cat a.txt")),
        (Language::Python, format!("{padding}print('alpha')")),
    ] {
        if w.offers(Tier::Bwrap) && w.has(language) {
            assert_eq!(w.run(Tier::Bwrap, request(language, &code)).stdout, "alpha\n");
        }
    }
}

#[test]
fn ex_1_a_missing_runtime_and_a_missing_command_are_named_in_one_line() {
    let mut w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let out = w.shell(Tier::Bwrap, "no-such-tool-x");
    assert_eq!(out.exit, ExitKind::Code(127));
    assert!(
        out.notes[0].starts_with("no-such-tool-x is not installed"),
        "{out:?}"
    );

    w.env.vars.insert("PATH".to_owned(), w.home.display().to_string());
    let e = w.try_run(Tier::Bwrap, request(Language::Lua, "")).unwrap_err();
    assert_eq!(e.code, Code::NoRuntime);
    assert!(e.message().contains("lua") && !e.message().contains('\n'));
}

#[test]
fn ex_2_ex_2b_file_and_source_reach_the_run() {
    let w = World::new();
    let big = "line of stored text é\n".repeat(100_000);
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let out = w.run(
            tier,
            ExecRequest {
                file: Some(w.project.join("src/b.txt")),
                source: Some(big.clone()),
                ..request(
                    Language::Shell,
                    "cat \"$CTX_FILE\"; wc -c; wc -c <\"$CTX_SOURCE\"; (echo x >>\"$CTX_SOURCE\") 2>/dev/null || echo protected",
                )
            },
        );
        let n = big.len();
        assert_eq!(
            out.stdout,
            format!("beta\n{n}\n{n}\nprotected\n"),
            "{tier:?} {out:?}"
        );
        let none = w.shell(tier, "cat; echo ${CTX_FILE-unset} ${CTX_SOURCE-unset}");
        assert_eq!(none.stdout, "unset unset\n");
    }
}

#[test]
fn ex_2_a_file_must_be_inside_the_project_and_may_be_in_another_worktree() {
    let w = World::new();
    let tree = w.home.join("work/other");
    git(&w.project, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    fs::write(tree.join("only-here.txt"), "other tree\n").unwrap();
    let with_file = |file| ExecRequest {
        file: Some(file),
        ..request(
            Language::Shell,
            "cat \"$CTX_FILE\"; echo x 2>/dev/null >>\"$CTX_FILE\"; true",
        )
    };
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let out = w.run(tier, with_file(tree.join("only-here.txt")));
        assert_eq!(out.stdout, "other tree\n", "{out:?}");
        let e = w
            .try_run(tier, with_file(w.home.join("outside.txt")))
            .unwrap_err();
        assert_eq!(e.code, Code::Outside);
    }
    assert_eq!(
        fs::read_to_string(tree.join("only-here.txt")).unwrap(),
        "other tree\n"
    );
}

#[test]
fn ex_7_ex_7b_the_environment_is_an_allowlist() {
    let mut w = World::new();
    let planted = w.project.join("bin");
    fs::create_dir(&planted).unwrap();
    std::os::unix::fs::symlink("/usr/bin/true", planted.join("bash")).unwrap();
    let path = format!("{}:relative:.:{}", planted.display(), w.env.vars["PATH"]);
    for (k, v) in [
        ("PATH", path.as_str()),
        ("NODE_OPTIONS", "--bad"),
        ("LD_PRELOAD", "/bad.so"),
        ("BASH_ENV", "/bad"),
        ("PYTHONSTARTUP", "/bad"),
        ("ANTHROPIC_API_KEY", "k"),
        ("GITHUB_TOKEN", "t"),
        ("HTTPS_PROXY", "http://proxy.invalid"),
        ("MY_SETTING", "passed"),
        ("NOT_LISTED", "x"),
    ] {
        w.env.vars.insert(k.to_owned(), v.to_owned());
    }
    w.config.sandbox.pass_env = ["MY_SETTING", "GITHUB_TOKEN", "NODE_OPTIONS"]
        .map(str::to_owned)
        .to_vec();
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let out = w.shell(
            tier,
            "env | cut -d= -f1 | sort | tr '\\n' ' '; echo; echo $PATH; echo $TERM $MY_SETTING",
        );
        let mut lines = out.stdout.lines();
        let names = lines.next().unwrap();
        for bad in [
            "NODE",
            "LD_PRELOAD",
            "BASH_ENV",
            "STARTUP",
            "KEY",
            "TOKEN",
            "PROXY",
            "NOT_LISTED",
        ] {
            assert!(!names.contains(bad), "{bad} in {names}");
        }
        let path = lines.next().unwrap();
        assert!(path.split(':').all(|p| p.starts_with('/')), "{path}");
        assert!(!path.contains(w.project.to_str().unwrap()), "{path}");
        assert_eq!(lines.next(), Some("dumb passed"));
    }
}

#[test]
fn ex_10_invalid_utf_8_is_replaced() {
    let w = World::new();
    if w.offers(Tier::Bwrap) {
        let out = w.shell(Tier::Bwrap, r"printf 'a\xff\xfeb'; printf '\xc3' >&2");
        assert_eq!(out.stdout, "a\u{fffd}\u{fffd}b");
        assert_eq!(out.stderr, "\u{fffd}");
    }
}
