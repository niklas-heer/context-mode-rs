use std::fs;
use std::path::{Path, PathBuf};

use cm_core::AgentId::{self, ClaudeCode, Codex, Gemini, VsCode, ZCode};
use cm_core::error::Code;

use crate::{adapter, env};

/// SQ-3: one named source per agent, and a missing one is reported.
#[test]
fn the_server_directory_has_one_source() {
    let mut env = env(Path::new("/start"));
    let cwd = |agent: AgentId, env: &_, flag: Option<&str>| {
        adapter(agent)
            .server_cwd(env, flag.map(Path::new))
            .map_err(|e| e.code)
    };
    assert_eq!(cwd(ClaudeCode, &env, None), Err(Code::NoProject));
    assert_eq!(cwd(VsCode, &env, None), Err(Code::NoProject));
    assert_eq!(cwd(VsCode, &env, Some("/app")), Ok(PathBuf::from("/app")));
    assert_eq!(
        cwd(VsCode, &env, Some("${workspaceFolder}")),
        Err(Code::NoProject)
    );
    assert_eq!(cwd(Codex, &env, None), Ok(PathBuf::from("/start")));
    assert_eq!(cwd(Gemini, &env, Some("/app")), Ok(PathBuf::from("/app")));
    env.vars
        .insert("CLAUDE_PROJECT_DIR".to_owned(), "/app".to_owned());
    env.vars.insert("ZCODE_PROJECT_DIR".to_owned(), "/z".to_owned());
    assert_eq!(cwd(ClaudeCode, &env, None), Ok(PathBuf::from("/app")));
    assert_eq!(cwd(ZCode, &env, None), Ok(PathBuf::from("/z")));
}

#[test]
fn the_server_session_comes_from_the_agents_variable() {
    let mut env = env(Path::new("/"));
    assert_eq!(adapter(ClaudeCode).server_session(&env), None);
    env.vars
        .insert("CLAUDE_CODE_SESSION_ID".to_owned(), "c-1".to_owned());
    env.vars.insert("ZCODE_SESSION_ID".to_owned(), "z-1".to_owned());
    assert_eq!(adapter(ClaudeCode).server_session(&env).as_deref(), Some("c-1"));
    assert_eq!(adapter(ZCode).server_session(&env).as_deref(), Some("z-1"));
    assert_eq!(adapter(Codex).server_session(&env), None);
}

/// SE-7: memory files that exist.
#[test]
fn claude_code_memory_is_found_from_a_worktree() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let (home, app) = (root.join("home"), root.join("my.app"));
    fs::create_dir_all(app.join(".git/objects")).unwrap();
    fs::write(app.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let name: String = app
        .to_string_lossy()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let memory = home.join(".claude/projects").join(name).join("memory");
    fs::create_dir_all(&memory).unwrap();
    fs::write(memory.join("MEMORY.md"), "x").unwrap();
    fs::write(memory.join("state.json"), "x").unwrap();
    fs::write(app.join("CLAUDE.md"), "x").unwrap();
    let files = adapter(ClaudeCode).memory_files(&env(&home), &app);
    assert_eq!(files, [memory.join("MEMORY.md"), app.join("CLAUDE.md")]);
}

/// HK-6: skills count also when the skill directory is a link to another place.
#[test]
fn linked_skills_are_instruction_roots() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let (home, app, shared) = (root.join("home"), root.join("app"), root.join("dotfiles/review"));
    fs::create_dir_all(home.join(".claude/skills")).unwrap();
    fs::create_dir_all(app.join(".claude/rules")).unwrap();
    fs::create_dir_all(&shared).unwrap();
    std::os::unix::fs::symlink(&shared, home.join(".claude/skills/review")).unwrap();
    let roots = adapter(ClaudeCode).instruction_roots(&env(&home), &app);
    assert_eq!(
        roots,
        [app.join(".claude/rules"), shared, home.join(".claude/skills")]
    );
}
