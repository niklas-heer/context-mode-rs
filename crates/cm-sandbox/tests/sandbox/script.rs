use std::time::Duration;

use cm_core::exec::{ExecRequest, ExitKind, Language, Tier};

use crate::world::{SECRET, World, request};

fn run(w: &World, code: &str) -> cm_core::exec::ExecOutcome {
    let source = Some("one\ntwo\n".to_owned());
    let file = Some(w.project.join("a.txt"));
    w.run(
        Tier::Bwrap,
        ExecRequest {
            file,
            source,
            timeout: Duration::from_secs(2),
            ..request(Language::Morrow, code)
        },
    )
}

#[test]
fn sb_11_a_script_reads_project_files_and_prints() {
    let w = World::new();
    let out = run(
        &w,
        r#"
import host
pub fn main() -> String {
    host.print(host.read_file("src/b.txt").unwrap_or("?"))
    host.print(host.read_file(host.file().unwrap_or("")).unwrap_or("?"))
    let lines = host.source().unwrap_or("").lines()
    f"{lines.len()} lines"
}"#,
    );
    assert_eq!(out.exit, ExitKind::Code(0), "{out:?}");
    assert_eq!(out.tier, Tier::Morrow);
    assert!(out.stdout.starts_with("beta\nalpha\n"), "{out:?}");
    assert!(out.stdout.ends_with(" lines"), "{out:?}");
}

#[test]
fn sb_11_a_script_cannot_leave_the_project() {
    let w = World::new();
    std::os::unix::fs::symlink(w.home.join(".ssh/id_ed25519"), w.project.join("link")).unwrap();
    for path in ["../../.ssh/id_ed25519", "link", "/etc/passwd", "src", "missing"] {
        let code = format!(
            "import host\npub fn main() {{ match host.read_file(\"{path}\") {{ Ok(t) => host.print(t), Err(e) => host.print(f\"refused {{e}}\") }} }}"
        );
        let out = run(&w, &code);
        assert!(out.stdout.starts_with("refused"), "{path}: {out:?}");
        assert!(!out.stdout.contains(SECRET));
    }
}

#[test]
fn sb_11_errors_and_budgets_end_the_run() {
    let w = World::new();
    let broken = run(&w, "pub fn main() { let x: Int = \"a\" }");
    assert_eq!(broken.exit, ExitKind::Code(1));
    assert!(broken.stderr.contains("error"), "{broken:?}");
    let empty = run(&w, "fn helper() {}");
    assert!(empty.stderr.contains("pub fn main()"), "{empty:?}");
    let unknown = run(&w, "extern fn exec(c: String)\npub fn main() { exec(\"ls\") }");
    assert!(unknown.stderr.contains("unbound extern"), "{unknown:?}");

    let endless = run(
        &w,
        "pub fn main() { let mut n = 0\n while true { n = (n + 1) % 1000 } }",
    );
    assert!(
        endless.exit == ExitKind::Timeout || endless.stderr.contains("fuel"),
        "{endless:?}"
    );
    assert!(endless.elapsed < Duration::from_secs(3));
    let greedy = run(
        &w,
        "pub fn main() { let mut s = \"0123456789\"\n while true { s = s + s } }",
    );
    assert_eq!(greedy.exit, ExitKind::Code(1), "{greedy:?}");
    assert!(greedy.stderr.contains("memory"), "{greedy:?}");
}
