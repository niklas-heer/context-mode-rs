//! The server as a process of its own: LC-2 and LC-4.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

use crate::common::World;

const ROLE: &str = "CM_MCP_TEST_SERVER";
const SERVER: &str = "process::server_process";

/// Not a test by itself: the process that the other tests start.
#[test]
fn server_process() {
    if std::env::var_os(ROLE).is_none() {
        return;
    }
    let world = World::new();
    let input = BufReader::new(std::io::stdin());
    cm_mcp::serve(world.services.clone(), &world.env, None, input, std::io::stderr()).unwrap();
}

/// Start `command` and wait until the server in it has answered a request.
fn start(command: &mut Command) -> (Child, ChildStdin, BufReader<ChildStderr>) {
    let mut child = command
        .env(ROLE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stderr.take().unwrap());
    let call =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ctx_stats","arguments":{}}}"#;
    writeln!(input, "{call}").unwrap();
    let mut line = String::new();
    while !line.contains("jsonrpc") {
        line.clear();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "the server did not start"
        );
    }
    (child, input, output)
}

#[test]
fn lc_4_the_server_ends_when_its_parent_dies() {
    // The shell starts the server with its own input, which this test keeps open, and then waits.
    let script = r#"exec 3<&0; "$0" "$1" --exact --nocapture <&3 & wait"#;
    let (mut shell, input, mut output) = start(
        Command::new("sh")
            .args(["-c", script])
            .arg(std::env::current_exe().unwrap())
            .arg(SERVER),
    );
    shell.kill().unwrap();
    shell.wait().unwrap();
    // The end of the output is the end of the last process that holds it.
    let (end, ended) = channel();
    std::thread::spawn(move || {
        output.read_to_end(&mut Vec::new()).unwrap();
        end.send(()).unwrap();
    });
    ended
        .recv_timeout(Duration::from_secs(5))
        .expect("the server ends within 5 s");
    drop(input);
}

#[cfg(target_os = "linux")]
#[test]
fn lc_2_an_idle_server_never_wakes_up() {
    let exe = std::env::current_exe().unwrap();
    let (mut server, input, _output) = start(Command::new(exe).args([SERVER, "--exact", "--nocapture"]));
    // Every time a thread goes to sleep adds one to its voluntary switches.
    let wakeups = || -> Vec<(String, u64)> {
        let tasks = std::fs::read_dir(format!("/proc/{}/task", server.id())).unwrap();
        let mut counts: Vec<_> = tasks
            .flatten()
            .map(|task| {
                let status = std::fs::read_to_string(task.path().join("status")).unwrap();
                let field = |name: &str| {
                    let line = status.lines().find(|l| l.starts_with(name)).unwrap();
                    line.split_whitespace().nth(1).unwrap().to_owned()
                };
                (field("Name:"), field("voluntary_ctxt_switches:").parse().unwrap())
            })
            .collect();
        counts.sort();
        counts
    };
    std::thread::sleep(Duration::from_millis(100));
    let before = wakeups();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(before, wakeups());
    assert!(
        before.iter().all(|(name, _)| name != "ctx-call"),
        "workers end: {before:?}"
    );
    drop(input);
    server.wait().unwrap();
}
