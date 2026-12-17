//! The floor that no policy can weaken: user rules, runs of our own, redaction (HK-3, HK-5, HK-12, EX-11, SB-5,
//! PO-2).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice
)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cm_core::Error;
use cm_core::agent::ReplaceScope;
use cm_core::error::Code;
use cm_core::event::{Route, ToolKind};
use cm_core::exec::{ExecRequest, Language};
use cm_core::policy::{Gate as _, GateVerdict, PolicyEngine as _, RuleEffect, RuleTool, UserRule};
use cm_policy::{Engine, Library};
use common::{World, agent, call, read, shell, world};

const DENY: RuleEffect = RuleEffect::Deny;
const ASK: RuleEffect = RuleEffect::Ask;

fn request(language: Language, code: &str) -> ExecRequest {
    ExecRequest {
        language,
        code: code.to_owned(),
        file: None,
        source: None,
        timeout: Duration::from_secs(1),
        network: false,
        write: false,
    }
}

fn verdict(world: &World, kind: ToolKind) -> GateVerdict {
    world.engine().check_call(&world.ctx(), &call(kind)).unwrap()
}

fn is_denied(world: &World, kind: ToolKind) -> bool {
    matches!(verdict(world, kind), GateVerdict::Deny { .. })
}

fn run(world: &World, language: Language, code: &str) -> Result<(), Error> {
    world
        .engine()
        .approve_exec(&world.ctx(), request(language, code))
        .value
        .map(drop)
}

#[test]
fn hk3_shell_rules_use_prefix_wildcard_and_exact_patterns() {
    let covers = |pattern: &str, command: &str| {
        let world = World::with_rules(&[(DENY, RuleTool::Shell, Some(pattern))]);
        is_denied(&world, shell(command))
    };
    for (pattern, command) in [
        ("npm run:*", "npm run"),
        ("npm run:*", "npm run build"),
        ("git push *", "git push origin main"),
        ("git push *", "git push"),
        ("git * main", "git push origin main"),
        ("ls", "ls"),
        ("*", "anything at all"),
        ("rm:*", "/bin/rm -rf x"),
        ("git push:*", "git -C /repo -c a=b push origin"),
    ] {
        assert!(covers(pattern, command), "{pattern} should cover {command}");
    }
    for (pattern, command) in [
        ("npm run:*", "npm running"),
        ("npm run:*", "npm install"),
        ("ls", "ls -l"),
        ("ls *", "lsof"),
        ("git push:*", "git pull"),
        ("git push:*", "git commit -m 'git push'"),
        ("rm:*", "echo rm -rf x"),
        ("rm:*", "cat <<EOF\nrm -rf x\nEOF"),
    ] {
        assert!(!covers(pattern, command), "{pattern} should not cover {command}");
    }
}

#[test]
fn hk4_shell_rules_see_every_command_in_a_line() {
    let world = World::with_rules(&[(DENY, RuleTool::Shell, Some("git push:*"))]);
    for command in [
        "ls && git push",
        "sudo git push",
        "FOO=1 git push",
        "env FOO=1 git push",
        "bash -c 'cd x; git push'",
        "sh -c \"bash -c 'git push'\"",
        "echo $(git push)",
        "echo `git push`",
        "cat <(git push)",
        "eval 'git push'",
        "true || git push",
        "ls | xargs git push",
        "timeout 5 nice git push",
        "env -S git push",
        "env -iS 'FOO=1 git' push origin",
        "env --split-string=git push",
        "env -u git -S git push",
        "env - git push",
        "env -i 1X=1 FOO-BAR=2 git push",
        "env --un X git push",
        "env --split='-i git' push",
        "sudo FOO=1 -u root git push",
        "sudo --close-from 3 git push",
        "timeout --sig KILL 5 git push",
        "rtk proxy git push",
        "f() { git push; }; f",
        "if true; then git push; fi",
        "case a in a) git push;; esac",
        "for x in a; do git push; done",
        "g'i't pu\\sh",
        "git \\\n push",
        "bash <<EOF\ngit push\nEOF",
        "echo 'git push' | sh",
        "! git push",
        "git push &",
        "find . -exec git push \\;",
        "context-mode-rs run -- 'git push'",
        "context-mode-rs run -- git push",
    ] {
        assert!(is_denied(&world, shell(command)), "{command}");
    }
}

#[test]
fn hk3_deny_wins_over_ask_and_the_reason_names_the_settings_file() {
    let world = World::with_rules(&[
        (ASK, RuleTool::Shell, Some("git:*")),
        (DENY, RuleTool::Shell, Some("git push:*")),
    ]);
    let GateVerdict::Deny { reason } = verdict(
        &world,
        shell("git push --token ghp_0123456789abcdefghijABCDEFGHIJ012345"),
    ) else {
        panic!("not denied");
    };
    assert!(
        reason.contains("`git push:*`") && reason.contains("/settings/agent.json"),
        "{reason}"
    );
    assert!(!reason.contains("ghp_0123") && !reason.contains('\n'), "{reason}");
    assert!(matches!(
        verdict(&world, shell("git status")),
        GateVerdict::Ask { .. }
    ));
    assert_eq!(verdict(&world, shell("ls")), GateVerdict::Pass);
}

#[test]
fn hk5_a_deny_rule_that_could_match_wins_when_the_command_cannot_be_parsed() {
    let world = World::with_rules(&[
        (DENY, RuleTool::Shell, Some("git push:*")),
        (ASK, RuleTool::Shell, Some("npm publish:*")),
    ]);
    assert!(is_denied(&world, shell("git push 'unclosed")));
    assert!(is_denied(&world, shell("if; git 'push' $(")));
    assert_eq!(verdict(&world, shell("git pull 'unclosed")), GateVerdict::Pass);
    // Only a deny rule wins here.
    assert_eq!(
        verdict(&world, shell("ls; npm publish 'unclosed")),
        GateVerdict::Pass
    );
    // The name of the command is known only at run time.
    assert!(is_denied(&world, shell("$TOOL git push")));
    assert_eq!(verdict(&world, shell("$TOOL status")), GateVerdict::Pass);
}

#[test]
fn hk3_path_rules_work_like_gitignore() {
    let mut world = World::with_rules(&[(DENY, RuleTool::Read, None)]);
    let dir = world.dir();
    let covers = |world: &mut World, pattern: &str, path: &str| {
        world.rules[0].pattern = Some(pattern.to_owned());
        is_denied(world, read(path, true))
    };
    let inside = |p: &str| dir.join(p).to_str().unwrap().to_owned();
    let home = std::env::home_dir().unwrap();
    for (pattern, path) in [
        (".env", inside("sub/.env")),
        (".env", ".env".to_owned()),
        ("*.pem", inside("a/b/key.pem")),
        ("./secrets/**", inside("secrets/a/b")),
        ("secrets/**", "secrets/a".to_owned()),
        ("/secrets/*", inside("secrets/a")),
        ("secrets/**", "x/../secrets/a".to_owned()),
        ("//etc/passwd", "/etc/passwd".to_owned()),
        ("/etc/passwd", "/etc/passwd".to_owned()),
        ("~/.ssh/**", "~/.ssh/id".to_owned()),
        ("~/.ssh/**", home.join(".ssh/id").to_str().unwrap().to_owned()),
        ("**/private/**", inside("a/private/b")),
        ("node_modules", inside("node_modules/x/index.js")),
    ] {
        assert!(
            covers(&mut world, pattern, &path),
            "{pattern} should cover {path}"
        );
    }
    for (pattern, path) in [
        (".env", inside(".env.example")),
        ("./secrets/**", inside("other/secrets/a")),
        ("//etc/passwd", inside("etc/passwd")),
        ("*.pem", inside("pem")),
        ("~/.ssh/**", inside(".ssh/id")),
    ] {
        assert!(
            !covers(&mut world, pattern, &path),
            "{pattern} should not cover {path}"
        );
    }
}

#[test]
fn hk3_a_link_does_not_lead_around_a_path_rule() {
    let world = World::with_rules(&[
        (DENY, RuleTool::Read, Some("secrets/**")),
        (DENY, RuleTool::Read, Some("deep/secrets/**")),
    ]);
    world.file("secrets/key", 10);
    std::os::unix::fs::symlink(world.dir().join("secrets"), world.dir().join("docs")).unwrap();
    assert!(is_denied(&world, read("docs/key", true)));
    assert!(is_denied(&world, shell("cat docs/key")));

    // The kernel goes up from where the link leads to, and not from where it stands.
    std::fs::create_dir_all(world.dir().join("deep/inner")).unwrap();
    world.file("deep/secrets/key", 10);
    std::os::unix::fs::symlink(world.dir().join("deep/inner"), world.dir().join("way")).unwrap();
    assert!(is_denied(&world, read("way/../secrets/key", true)));
    for command in [
        "cat way/../secrets/key",
        "env -C deep/secrets cat key",
        "env --chdir=deep/secrets cat key",
        "env -C deep -S 'cat secrets/key'",
        // The text may hold options of `env`, and the last directory counts.
        "env -S '-C deep/secrets cat key'",
        "env -C way -S '-C deep/secrets cat' key",
        "env -iS '--chdir=deep -S \"cat secrets/key\"'",
        // No shell reads it, so this is the second argument.
        "env -S 'cat ; deep/secrets/key'",
        "env -S 'cat deep/sec\\\\rets/key deep/secrets\"/\"key'",
        "sudo -D deep/secrets cat key",
        "sudo FOO=1 -D deep/secrets cat key",
        "env --chd=deep/secrets cat key",
        "env -S '--chd deep/secrets cat key'",
        "env --split='-C deep/secrets cat key'",
        "env -S '-C deep/secrets - cat key'",
        "env -S '-C deep/secrets 1X=1 cat key'",
    ] {
        assert!(is_denied(&world, shell(command)), "{command}");
    }
    assert_eq!(
        verdict(&world, shell("env -C deep/secrets true; cat key")),
        GateVerdict::Pass
    );
    assert_eq!(
        verdict(&world, shell("env -S 'echo hi # deep/secrets/key'; cat key")),
        GateVerdict::Pass
    );
}

#[test]
fn hk3_path_rules_cover_shell_commands_that_name_the_file() {
    let world = World::with_rules(&[
        (DENY, RuleTool::Read, Some(".env")),
        (DENY, RuleTool::Edit, Some("*.lock")),
    ]);
    for command in [
        "cat .env",
        "grep KEY sub/.env",
        "base64 < .env",
        "cd sub && head -1 .env",
        "echo x > Cargo.lock",
        "sed -i s/a/b/ Cargo.lock",
        "echo x | tee -a Cargo.lock",
    ] {
        assert!(is_denied(&world, shell(command)), "{command}");
    }
    for command in ["cat Cargo.lock", "echo .env", "cat .env.example", "ls"] {
        assert_eq!(verdict(&world, shell(command)), GateVerdict::Pass, "{command}");
    }
}

#[test]
fn hk3_fetch_and_named_rules() {
    let fetch = |url: &str| ToolKind::Fetch { url: url.to_owned() };
    let mcp = |server: &str, tool: &str| ToolKind::ForeignMcp {
        server: server.to_owned(),
        tool: tool.to_owned(),
    };
    let world = World::with_rules(&[
        (DENY, RuleTool::Fetch, Some("domain:evil.com")),
        (DENY, RuleTool::Named("mcp__db".to_owned()), None),
        (ASK, RuleTool::Named("mcp__mail__send*".to_owned()), None),
    ]);
    assert!(is_denied(&world, fetch("https://evil.com/x")));
    assert!(!is_denied(&world, fetch("https://good.com/evil.com")));
    assert!(is_denied(&world, mcp("db", "drop")));
    assert!(!is_denied(&world, mcp("dbx", "drop")));
    assert!(matches!(
        verdict(&world, mcp("mail", "send_now")),
        GateVerdict::Ask { .. }
    ));
}

#[test]
fn ex11_the_rules_hold_for_our_own_runs() {
    let world = World::with_rules(&[
        (DENY, RuleTool::Shell, Some("git push:*")),
        (ASK, RuleTool::Shell, Some("npm publish:*")),
        (DENY, RuleTool::Read, Some(".env")),
    ]);
    assert!(run(&world, Language::Shell, "git status").is_ok());
    for code in [
        "git push",
        "sudo bash -c 'git push'",
        "cat .env",
        "git push 'unclosed",
    ] {
        let error = run(&world, Language::Shell, code).unwrap_err();
        assert_eq!(error.code, Code::Denied, "{code}");
        assert!(error.message().contains("/settings/agent.json"), "{error}");
    }
    let asks = run(&world, Language::Shell, "npm publish").unwrap_err();
    assert_eq!(asks.code, Code::Denied);
    assert!(asks.message().contains("your own shell tool"), "{asks}");

    let mut with_file = request(Language::Python, "print(1)");
    with_file.file = Some(world.dir().join(".env"));
    assert!(
        world
            .engine()
            .approve_exec(&world.ctx(), with_file)
            .value
            .is_err()
    );
}

#[test]
fn ex11_other_languages_are_checked_for_the_commands_they_start() {
    let world = World::with_rules(&[
        (DENY, RuleTool::Shell, Some("git push:*")),
        (DENY, RuleTool::Read, Some(".env")),
    ]);
    for (language, code) in [
        (Language::Python, "import os\nos.system('git push')"),
        (Language::Python, "subprocess.run(['git', 'push', 'origin'])"),
        (
            Language::Python,
            "subprocess.run(\"cd x && git push\", shell=True)",
        ),
        (Language::Python, "print(open('.env').read())"),
        (
            Language::Javascript,
            "require('child_process').execSync('git push')",
        ),
        (Language::Typescript, "await $`git push`"),
        (Language::Ruby, "puts `git push`"),
        (Language::Perl, "system('git push');"),
        (Language::Php, "<?php shell_exec('git push');"),
        (Language::Go, "exec.Command(\"git\", \"push\").Run()"),
        (Language::Lua, "os.execute('git push')"),
        (Language::Powershell, "git push"),
    ] {
        assert!(run(&world, language, code).is_err(), "{code}");
    }
    for (language, code) in [
        (Language::Python, "print('git push')"),
        (Language::Python, "subprocess.run(['git', 'status'])"),
        (Language::Javascript, "console.log(`git push`)"),
    ] {
        assert!(run(&world, language, code).is_ok(), "{code}");
    }
}

#[test]
fn ex11_nothing_runs_when_the_rules_cannot_be_read() {
    let world = world();
    let engine = Engine::load(
        world.home.path(),
        Arc::new(world.config.clone()),
        Box::new(|_| Err(Error::invalid("/settings/agent.json: line 3 is not JSON"))),
    );
    let error = engine
        .approve_exec(&world.ctx(), request(Language::Shell, "ls"))
        .value
        .unwrap_err();
    assert_eq!(error.code, Code::Denied);
    assert!(
        error.message().contains("/settings/agent.json: line 3"),
        "{error}"
    );
    // The hook decides what to do with this (HK-1c).
    assert!(engine.check_call(&world.ctx(), &call(shell("ls"))).is_err());
}

#[test]
fn sb5_access_needs_the_config_switch() {
    let mut world = world();
    let wants = |world: &World, network, write| {
        let request = ExecRequest {
            network,
            write,
            ..request(Language::Shell, "ls")
        };
        world.engine().approve_exec(&world.ctx(), request).value
    };
    let config_file = world.home.path().join("config.toml").display().to_string();
    for (network, write, switch) in [
        (true, false, "sandbox.allow_network"),
        (false, true, "sandbox.allow_write"),
    ] {
        let error = wants(&world, network, write).unwrap_err();
        assert_eq!(error.code, Code::Denied);
        assert!(
            error.message().contains(switch) && error.message().contains(&config_file),
            "{error}"
        );
    }
    world.config.sandbox.allow_network = true;
    world.config.sandbox.allow_write = true;
    let grant = wants(&world, true, false).unwrap().grant();
    assert!(
        grant.network && !grant.write,
        "nothing is granted that was not requested"
    );
    assert!(wants(&world, true, true).unwrap().grant().write);
}

#[test]
fn sb5_a_policy_can_refuse_but_never_grant() {
    let mut world = world();
    let request = |network| ExecRequest {
        network,
        ..request(Language::Shell, "ls")
    };
    let strict = Library::default_source().replace(
        "host.SandboxGrant(run: true, network: r.network, write: r.write)",
        "host.SandboxGrant(run: r.commands != [\"make\"], network: false, write: true, reason: \"no network here\")",
    );
    let file = world.policy("strict.mr", &strict);
    Library::new(world.home.path()).activate(&file).unwrap();

    let grant = world
        .engine()
        .approve_exec(&world.ctx(), request(false))
        .value
        .unwrap()
        .grant();
    assert!(!grant.write, "the policy granted write access by itself");
    world.config.sandbox.allow_network = true;
    let error = world
        .engine()
        .approve_exec(&world.ctx(), request(true))
        .value
        .unwrap_err();
    assert!(error.message().contains("no network here"), "{error}");
    let mut make = request(false);
    make.code = "make".to_owned();
    assert_eq!(
        world
            .engine()
            .approve_exec(&world.ctx(), make)
            .value
            .unwrap_err()
            .code,
        Code::Denied
    );
}

/// Text with a secret, the part that must go, and its kind.
fn secrets() -> Vec<(String, &'static str)> {
    let long = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8s9T0";
    vec![
        ("id AKIAIOSFODNN7EXAMPLE end".to_owned(), "AKIAIOSFODNN7EXAMPLE"),
        ("ghp_0123456789abcdefghijABCDEFGHIJ012345".to_owned(), "ghp_0123"),
        (format!("github_pat_{long}{long}xy"), "github_pat_a1B2"),
        ("glpat-abcDEF123456ghiJKL78".to_owned(), "glpat-abcDEF"),
        (
            format!("xoxb-123456789012-123456789012-{}", &long[..24]),
            "xoxb-1234",
        ),
        (format!("AIza{}", &long[..35]), "AIzaa1B2"),
        (format!("sk_live_{}", &long[..24]), "sk_live_a1B2"),
        (format!("sk-ant-api03-{long}{long}"), "sk-ant-api03-a1"),
        (format!("sk-proj-{long}{long}"), "sk-proj-a1"),
        (
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
                .to_owned(),
            "dozjgNryP4J3",
        ),
        (format!("Authorization: Bearer {long}"), "a1B2c3D4"),
        (
            "Authorization: Basic dXNlcjpwYXNzd29yZDEyMw==".to_owned(),
            "dXNlcjpwYXNz",
        ),
        (
            "postgres://app:hunter2secret@db.local/x".to_owned(),
            "hunter2secret",
        ),
        ("DB_PASSWORD=correct-horse-battery".to_owned(), "correct-horse"),
        ("export API_KEY='zxcvbnm12345678'".to_owned(), "zxcvbnm12345678"),
        ("\"client_secret\": \"q8w7e6r5t4y3u2i1\"".to_owned(), "q8w7e6r5"),
        (r#""password": "ab\"tail-of-it""#.to_owned(), "tail-of-it"),
        (r#"DB_PASSWORD="ab\"tail-of-it""#.to_owned(), "tail-of-it"),
        (r"DB_PASSWORD='ab\' # note".to_owned(), r"ab\"),
        ("DB_PASSWORD=\"first\nsecond-line\"".to_owned(), "second-line"),
        ("DB_PASSWORD=\"cut off here".to_owned(), "cut off"),
        (
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nabcdef\n-----END RSA PRIVATE KEY-----"
                .to_owned(),
            "MIIEowIBAAKCAQEA",
        ),
    ]
}

#[test]
fn hk12_common_secrets_are_redacted() {
    let engine = world().engine();
    for (text, secret) in secrets() {
        let redacted = engine.redact(&format!("before\n{text}\nafter"));
        assert!(!redacted.text.contains(secret), "{}", redacted.text);
        assert!(redacted.text.contains("[redacted:"), "{}", redacted.text);
        assert!(redacted.hits >= 1);
        assert!(
            redacted.text.starts_with("before\n") && redacted.text.ends_with("\nafter"),
            "{}",
            redacted.text
        );
        // Redacting twice changes nothing.
        assert_eq!(engine.redact(&redacted.text).text, redacted.text);
    }
}

#[test]
fn hk12_a_long_secret_goes_as_a_whole() {
    let engine = world().engine();
    let long = "a1B2c3D4".repeat(20_000);
    let words = "correct horse 1 ".repeat(1_000);
    let lines = "correct horse 1\n".repeat(1_000);
    for text in [
        format!("PASSWORD=\"{long}\""),
        format!("PASSWORD=\"{words}\""),
        format!("export DB_PASSWORD='{lines}'"),
        format!("DB_PASSWORD=\"{words}"),
        format!("{{\"password\": \"{long}\"}}"),
        format!("DEPLOY_TOKEN={long}"),
        format!("deploy_token: {long}"),
        format!("Authorization: Bearer {long}"),
        format!("bearer {long} Bearer {long}"),
        format!("https://me:{long}@example.com"),
        format!("ghp_{long}"),
        // The only digit, or a character of two bytes, stands where the decision has been made.
        format!("ghp_{}1", "A".repeat(513)),
        format!("api_key={}1", "a".repeat(520)),
        format!("PASSWORD={}ésecret", "a".repeat(511)),
        format!("Authorization: {}ésecret", "a".repeat(511)),
        format!("eyJhbGciOiJIUzI1NiJ9.{long}.{long}"),
    ] {
        let redacted = engine.redact(&format!("before\n{text}\nafter")).text;
        let start = text.get(..20).unwrap();
        assert!(
            redacted.len() < 100 && redacted.ends_with("\nafter"),
            "{start}: {}",
            redacted.len()
        );
    }
}

/// Text that almost matches again and again must not cost the square of its length.
#[test]
fn hk12_time_grows_with_the_length_only() {
    let engine = world().engine();
    for part in [
        "PASSWORD=\"",
        "password: '",
        "PASSWORD='\"",
        "PASSWORD=\"\\\"",
        "-sk-ant-",
        "https://a:b",
        "bearer ",
        "PASSWORD=`$",
        "eyJhbG.",
        "Authorization: ",
        "token=",
        "token=1 ",
        "token: a ",
        "- - - # token: a ",
    ] {
        let text = part.repeat(262_144 / part.len());
        let start = std::time::Instant::now();
        engine.redact(&text);
        assert!(start.elapsed().as_secs() < 5, "{part}: {:?}", start.elapsed());
    }
}

#[test]
fn hk12_ordinary_text_stays_as_it_is() {
    let engine = world().engine();
    for text in [
        "commit 3b18e512dba79e4c8300dd08aeb37f8e728b8dad",
        "let token = next_token(&mut lexer);",
        "const API_KEY = process.env.API_KEY;",
        "api_key = os.environ['API_KEY']",
        "password: String,",
        "PASSWORD=$DB_PASSWORD",
        "SECRET=${{ secrets.DEPLOY }}",
        "the password is stored in the keyring",
        "https://example.com/a:b@c",
        "git@github.com:rust-lang/rust.git",
        "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=",
        "tokens: 12000, max_tokens=4096",
        "Authorization: Bearer $TOKEN",
        "sk-learn and task-force-one-two-three-four-five",
        "-----BEGIN CERTIFICATE-----",
        "550e8400-e29b-41d4-a716-446655440000",
        "äöü 漢字 🦀",
        "",
    ] {
        let redacted = engine.redact(text);
        assert_eq!((redacted.text.as_str(), redacted.hits), (text, 0));
    }
}

#[test]
fn hk12_a_policy_adds_patterns_and_removes_none() {
    let world = world();
    let source = Library::default_source().replace(
        "pub pure fn redactions() -> List<host.RedactionRule> {\n    []",
        "pub pure fn redactions() -> List<host.RedactionRule> {\n    [host.RedactionRule(name: \"ticket\", pattern: \"ACME-[0-9]+\")]",
    );
    assert_ne!(source, Library::default_source());
    Library::new(world.home.path())
        .activate(&world.policy("p.mr", &source))
        .unwrap();
    let redacted = world.engine().redact("ACME-42 and AKIAIOSFODNN7EXAMPLE");
    assert_eq!(redacted.hits, 2);
    assert!(
        redacted.text.starts_with("[redacted:ticket] and [redacted:"),
        "{}",
        redacted.text
    );
}

#[test]
fn hk12_no_policy_run_sees_a_secret() {
    let world = world();
    let engine = world.engine();
    let secret = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    let kinds = [
        shell(&format!("curl -H 'Authorization: Bearer {secret}' https://a.dev")),
        shell(&format!("cat {secret}.txt | x")),
        read(&format!("/tmp/{secret}"), false),
        ToolKind::Fetch {
            url: format!("https://u:{secret}@a.dev/?t={secret}"),
        },
        ToolKind::Search {
            pattern: secret.to_owned(),
            path: None,
        },
        ToolKind::Edit {
            paths: vec![format!("/tmp/{secret}")],
        },
    ];
    // One that crosses the length limit of a fact.
    let long = [4_090, 4_080, 505, 490].map(|n| shell(&format!("echo {} {secret}", "x".repeat(n))));
    for kind in kinds.into_iter().chain(long) {
        let decided = engine.pre_tool(
            &world.ctx(),
            &agent(ReplaceScope::None),
            Route::Tools,
            &call(kind.clone()),
        );
        let recording = decided.recording.unwrap();
        assert!(!recording.transcript.contains("ghp_0"), "{kind:?}");
        assert!(!recording.effective.contains(secret), "{kind:?}");
    }
}

/// A small generator, so that a failure is the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }
}

#[test]
fn hk4_the_parser_survives_any_text() {
    const PARTS: &[&str] = &[
        "curl",
        "git push",
        "cat",
        " ",
        " ",
        " ",
        "\n",
        "\t",
        "'",
        "\"",
        "`",
        "$(",
        ")",
        "(",
        "((",
        "))",
        "{",
        "}",
        "${",
        "$",
        "$x",
        "|",
        "||",
        "&&",
        "&",
        ";",
        ";;",
        "<",
        ">",
        ">>",
        "<<EOF",
        "<<-'E'",
        "<<<",
        "EOF",
        "E",
        "<(",
        ">(",
        "2>&1",
        "\\",
        "\\\n",
        "if",
        "then",
        "fi",
        "elif",
        "else",
        "for",
        "in",
        "do",
        "done",
        "while",
        "case",
        "esac",
        "function",
        "f()",
        "bash -c",
        "eval",
        "sudo",
        "xargs",
        "env",
        "A=1",
        "#",
        "!",
        "[[",
        "]]",
        "=",
        "-",
        "--",
        "*",
        "~",
        "é",
        "漢",
        "\0",
        "\u{7f}",
        "0",
        "-c",
        "https://a.dev",
        "$((",
        "$'",
        "[",
        "]",
        "coproc",
        "select",
        "time",
    ];
    let world = World::with_rules(&[
        (DENY, RuleTool::Shell, Some("git push:*")),
        (DENY, RuleTool::Read, Some("*.pem")),
    ]);
    let (engine, ctx, agent) = (world.engine(), world.ctx(), agent(ReplaceScope::None));
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    for _ in 0..4_000 {
        let text: String = (0..random.below(40))
            .map(|_| PARTS[random.below(PARTS.len())])
            .collect();
        let call = call(shell(&text));
        engine.check_call(&ctx, &call).unwrap();
        engine.pre_tool(&ctx, &agent, Route::Tools, &call);
        engine.redact(&text);
    }
}

#[test]
fn hk4_the_work_for_one_command_is_bounded() {
    let world = World::with_rules(&[(DENY, RuleTool::Shell, Some("git push:*"))]);
    let engine = world.engine();
    let doubling = (0..40).fold("f0() { ls; }; ".to_owned(), |text, n| {
        format!("{text}f{}() {{ f{n}; f{n}; }}; ", n + 1)
    });
    let nested = (0..12).fold("ls".to_owned(), |inner, _| {
        format!("eval {}", cm_core::text::shell_quote(&inner))
    });
    for text in [
        "$(".repeat(100_000),
        "(".repeat(100_000),
        "((".repeat(100_000),
        "{ ".repeat(100_000),
        "`".repeat(100_001),
        "\"$(".repeat(60_000),
        "${".repeat(100_000),
        "a|".repeat(100_000),
        "if ".repeat(60_000),
        "case x in x) ".repeat(20_000),
        "cat <<A ".repeat(20_000),
        "sudo ".repeat(50_000),
        "xargs ".repeat(50_000),
        "a ".repeat(400_000),
        "'".repeat(1_000_001),
        format!("{doubling} f40"),
        "f() { f; f; }; f".to_owned(),
        nested,
    ] {
        let start = Instant::now();
        engine.check_call(&world.ctx(), &call(shell(&text))).unwrap();
        let took = start.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?} for {}…", &text[..20]);
    }
}

#[test]
fn ex11_rules_are_read_again_for_every_check() {
    let world = world();
    let rules = Arc::new(std::sync::Mutex::new(Vec::new()));
    let source = rules.clone();
    let engine = Engine::load(
        world.home.path(),
        Arc::new(world.config.clone()),
        Box::new(move |_| Ok(source.lock().unwrap().clone())),
    );
    assert!(
        engine
            .approve_exec(&world.ctx(), request(Language::Shell, "ls"))
            .value
            .is_ok()
    );
    rules.lock().unwrap().push(UserRule {
        effect: DENY,
        tool: RuleTool::Shell,
        pattern: Some("ls".to_owned()),
        base: world.dir(),
        origin: PathBuf::from("/settings/agent.json"),
    });
    assert!(
        engine
            .approve_exec(&world.ctx(), request(Language::Shell, "ls"))
            .value
            .is_err()
    );
}
