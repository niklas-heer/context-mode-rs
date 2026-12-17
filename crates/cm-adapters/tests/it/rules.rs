//! EX-11, HK-3: the user's own rules, read from files that these tests write.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use cm_core::AgentId::{
    self, ClaudeCode, Codex, CopilotCli, Gemini, Kiro, Omp, OpenCode, Pi, Qwen, VsCode, ZCode,
};
use cm_core::adapter::Env;
use cm_core::policy::{RuleEffect, UserRule};

use crate::{adapter, env};

struct Files {
    dir: tempfile::TempDir,
    env: Env,
}

impl Files {
    /// Paths start with `home/` or `app/`.
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut env = env(&dir.path().join("home"));
        // Keeps the test away from files that an administrator of this machine may have written.
        for name in [
            "QWEN_CODE_SYSTEM_SETTINGS_PATH",
            "GEMINI_CLI_SYSTEM_SETTINGS_PATH",
        ] {
            let missing = dir.path().join("system.json");
            env.vars.insert(name.to_owned(), missing.display().to_string());
        }
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self { dir, env }
    }

    fn app(&self) -> PathBuf {
        self.dir.path().join("app")
    }

    fn rules(&self, agent: AgentId) -> cm_core::Result<Vec<UserRule>> {
        adapter(agent).user_rules(&self.env, &self.app())
    }

    /// One line per rule: `deny Shell git push *`.
    fn shown(&self, agent: AgentId) -> String {
        let mut out = String::new();
        for rule in self.rules(agent).unwrap() {
            let effect = if rule.effect == RuleEffect::Deny {
                "deny"
            } else {
                "ask"
            };
            let pattern = rule.pattern.unwrap_or_else(|| "(all)".to_owned());
            writeln!(out, "{effect} {:?} {pattern}", rule.tool).unwrap();
        }
        out
    }
}

#[test]
fn claude_code_rules_come_from_user_project_and_local_settings() {
    let files = Files::new(&[
        (
            "home/.claude/settings.json",
            r#"{"permissions": {"deny": ["Read(/secrets/**)", "Read(~/.ssh/**)"], "allow": ["Bash(ls *)"]}}"#,
        ),
        (
            "app/.claude/settings.json",
            r#"{
              // shared with the team
              "permissions": {
                "deny": ["Bash(git push:*)", "Edit(/generated/**)", "WebFetch(domain:evil.test)", "mcp__github", "Write(x)"],
                "ask": ["Bash(npm publish *)", "Bash(*)"],
              }
            }"#,
        ),
        (
            "app/.claude/settings.local.json",
            r#"{"permissions": {"deny": ["mcp__*", "Read(.env)", 7]}}"#,
        ),
    ]);
    let expected = "\
deny Read /secrets/**
deny Read ~/.ssh/**
deny Shell git push:*
deny Edit /generated/**
deny Fetch domain:evil.test
deny Named(\"mcp__github__*\") (all)
ask Shell npm publish *
ask Shell (all)
deny Named(\"mcp__*\") (all)
deny Read .env
";
    assert_eq!(files.shown(ClaudeCode), expected);
    let rules = files.rules(ClaudeCode).unwrap();
    // `/path` starts at the directory of the settings file's scope.
    assert_eq!(rules[0].base, files.env.home.join(".claude"));
    assert_eq!(rules[1].base, files.app());
    assert_eq!(rules[3].base, files.app());
    assert_eq!(rules[3].origin, files.app().join(".claude/settings.json"));
}

#[test]
fn claude_code_honours_its_config_directory() {
    let mut files = Files::new(&[(
        "other/settings.json",
        r#"{"permissions": {"deny": ["Bash(nc *)"]}}"#,
    )]);
    let other = files.dir.path().join("other").display().to_string();
    files.env.vars.insert("CLAUDE_CONFIG_DIR".to_owned(), other);
    assert_eq!(files.shown(ClaudeCode), "deny Shell nc *\n");
}

#[test]
fn codex_prefix_rules_are_expanded() {
    let files = Files::new(&[
        (
            "home/.codex/rules/default.rules",
            r#"
# everything that leaves the machine
prefix_rule(
    pattern = ["gh", ["pr", "issue"], "create"],
    decision = "forbidden",
    justification = "ask a human",
    match = [["gh", "pr", "create"]],
)
prefix_rule(pattern=["cargo", "test"], decision="allow")
prefix_rule(pattern=["ls"])
host_executable(name = "git", paths = ["/usr/bin/git"])
"#,
        ),
        (
            "app/.codex/rules/team.rules",
            "prefix_rule(pattern = ['git', r'push'], decision = \"\"\"prompt\"\"\")\n",
        ),
        ("app/.codex/rules/notes.txt", "not a rule file"),
    ]);
    let expected = "deny Shell gh pr create *\ndeny Shell gh issue create *\nask Shell git push *\n";
    assert_eq!(files.shown(Codex), expected);
}

/// A Starlark program could compute anything, so a file with more than plain calls is refused.
#[test]
fn codex_rules_that_are_programs_are_an_error() {
    for text in [
        "bad = [\"rm\"]\nprefix_rule(pattern = bad, decision = \"forbidden\")",
        "prefix_rule(pattern = words, decision = \"forbidden\")",
        "prefix_rule(pattern = [\"rm\"], decision = \"never\")",
        "prefix_rule(pattern = [\"rm\"",
        "prefix_rule(pattern = [\"rm",
        "load(\"x\")",
    ] {
        let files = Files::new(&[("home/.codex/rules/a.rules", text)]);
        let error = files.rules(Codex).unwrap_err().to_string();
        assert!(error.contains("a.rules cannot be read"), "{text}: {error}");
    }
}

#[test]
fn gemini_policies_and_settings_are_read() {
    let files = Files::new(&[
        (
            "home/.gemini/policies/mine.toml",
            r#"
[[rule]]
toolName = "run_shell_command"
commandPrefix = ["git push", "npm publish"]
decision = "deny"
priority = 500

[[rule]]
commandRegex = "docker (run|exec)"
decision = "deny"
priority = 500

[[rule]]
mcpName = "github"
decision = "ask_user"
priority = 10

[[rule]]
toolName = ["write_file", "web_fetch"]
decision = "deny"
priority = 10
"#,
        ),
        (
            "app/.gemini/settings.json",
            r#"{"tools": {"exclude": ["run_shell_command(rm -rf)", "read_file"], "confirmationRequired": ["replace"]}}"#,
        ),
    ]);
    let expected = "\
deny Shell rm -rf *
deny Read (all)
ask Named(\"replace\") (all)
deny Shell git push *
deny Shell npm publish *
ask Shell docker *
ask Named(\"mcp_github_*\") (all)
deny Named(\"write_file\") (all)
deny Fetch (all)
";
    assert_eq!(files.shown(Gemini), expected);
}

/// `docs/adapters.md`: a rule with an exception cannot be a deny rule, or the hook would deny the exception.
#[test]
fn a_gemini_denial_with_a_stronger_allow_rule_becomes_ask() {
    let files = Files::new(&[(
        "home/.gemini/policies/mine.toml",
        r#"
[[rule]]
commandPrefix = "git"
decision = "deny"
priority = 10

[[rule]]
commandPrefix = "git status"
decision = "allow"
priority = 20
"#,
    )]);
    assert_eq!(files.shown(Gemini), "ask Shell git *\n");
}

#[test]
fn qwen_names_are_translated() {
    let files = Files::new(&[(
        "home/.qwen/settings.json",
        r#"{"permissions": {"deny": ["Shell(rm -rf *)", "ReadFile(.env)", "WebFetch(evil.test)", "WriteFile"], "ask": ["Edit"]}}"#,
    )]);
    let expected = "\
deny Shell rm -rf *
deny Read .env
deny Fetch domain:evil.test
deny Fetch domain:*.evil.test
deny Named(\"write_file\") (all)
ask Edit (all)
";
    assert_eq!(files.shown(Qwen), expected);
}

#[test]
fn opencode_rules_respect_that_the_last_match_wins() {
    let files = Files::new(&[
        (
            "home/.config/opencode/opencode.json",
            r#"{"permission": {"*": "ask", "bash": {"git *": "allow", "rm *": "deny", "curl ?": "deny"}, "read": "allow",
                "edit": {"*": "deny", "docs/*.md": "allow"}, "webfetch": {"https://evil.test/*": "deny"}, "task": "deny"}}"#,
        ),
        // The project allows what the user's file denied. That has no effect for us.
        (
            "app/opencode.jsonc",
            "{\"permission\": {\"bash\": {\"rm *\": \"allow\"}}, /* old */ \"tools\": {\"skill\": false}}",
        ),
    ]);
    let expected = "\
deny Named(\"task\") (all)
ask Shell (all)
deny Shell rm *
ask Shell curl *
ask Edit (all)
ask Fetch (all)
deny Fetch domain:evil.test
deny Named(\"skill\") (all)
";
    assert_eq!(files.shown(OpenCode), expected);
    let all = Files::new(&[("app/opencode.json", r#"{"permission": "deny"}"#)]);
    assert_eq!(
        all.shown(OpenCode),
        "deny Shell (all)\ndeny Read (all)\ndeny Edit (all)\ndeny Fetch (all)\n"
    );
}

#[test]
fn kiro_permissions_are_read() {
    let files = Files::new(&[(
        "home/.kiro/settings/permissions.yaml",
        r#"
# my rules
rules:
  - capability: shell
    match: ["rm -rf *", 'sudo *']   # never
    effect: deny
  - capability: fs_write
    match:
      - "*.pem"
      - /etc/**
    effect: deny
  - capability: mcp
    match: ["github/*"]
    exclude: ["github/get_issue"]
    effect: deny
  - capability: web_fetch
    effect: ask
  - capability: fs_read
    effect: allow
"#,
    )]);
    let expected = "\
deny Shell rm -rf *
deny Shell sudo *
deny Edit *.pem
deny Edit //etc/**
ask Named(\"mcp__github__*\") (all)
ask Fetch (all)
";
    assert_eq!(files.shown(Kiro), expected);
}

#[test]
fn zcode_and_vscode_settings_are_read() {
    let files = Files::new(&[
        (
            "home/.zcode/cli/config.json",
            r#"{"permission": {"disallowedTools": ["Bash(git push *)", "Write"]}}"#,
        ),
        (
            "home/.config/Code/User/settings.json",
            r#"{"chat.tools.terminal.autoApprove": {"rm": false, "ls": true, "/^docker\\b/i": false, "kill": {"approve": false, "matchCommandLine": true}}}"#,
        ),
    ]);
    assert_eq!(
        files.shown(ZCode),
        "deny Shell git push *\ndeny Named(\"Write\") (all)\n"
    );
    if cfg!(target_os = "linux") {
        assert_eq!(
            files.shown(VsCode),
            "ask Shell rm *\nask Shell docker*\nask Shell kill *\n"
        );
    }
}

/// EX-11: rules that exist and cannot be read are an error, and missing files are not.
#[test]
fn a_broken_file_is_an_error_that_names_it() {
    for (agent, file) in [
        (ClaudeCode, "app/.claude/settings.json"),
        (Gemini, "home/.gemini/policies/a.toml"),
        (Gemini, "home/.gemini/settings.json"),
        (Qwen, "app/.qwen/settings.json"),
        (Kiro, "home/.kiro/settings/permissions.yaml"),
        (ZCode, "app/zcode.json"),
        (OpenCode, "app/opencode.json"),
    ] {
        let files = Files::new(&[(file, "{ \"permissions\": [")]);
        let error = files.rules(agent).unwrap_err().to_string();
        let name = Path::new(file)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            error.contains(&name) && error.contains("Fix the file"),
            "{agent}: {error}"
        );
    }
    let directory = Files::new(&[("app/.claude/settings.json/x", "")]);
    assert!(directory.rules(ClaudeCode).is_err());
    let nothing = Files::new(&[]);
    for agent in [
        Codex, Gemini, Qwen, CopilotCli, VsCode, Kiro, ZCode, Pi, Omp, OpenCode,
    ] {
        assert_eq!(nothing.rules(agent).unwrap(), [], "{agent}");
    }
}
