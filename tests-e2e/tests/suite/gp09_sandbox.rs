//! GP9: what code in the sandbox can see, change and reach, and what happens to secrets.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tests_e2e::doctor::{self, Status};
use tests_e2e::http::{Response, Server};
use tests_e2e::proc::{Sleeper, installed};
use tests_e2e::world::{snapshot, write};
use tests_e2e::{Mcp, Reply, Session, Tool, World, need, text};

const AGENT: &str = "claude-code";

#[track_caller]
fn python(server: &mut Mcp, code: &str) -> Reply {
    server.call("ctx_execute", json!({"language": "python", "code": code}))
}

#[track_caller]
fn tier(server: &mut Mcp) -> String {
    server.shell("true").ok().head().tier
}

/// A server whose runs use bubblewrap. `None` with a printed reason when the machine has none.
#[track_caller]
fn bwrap_server(world: &World) -> Option<Mcp> {
    if !installed(&["bwrap"]) {
        eprintln!("SKIP: bubblewrap is not installed");
        return None;
    }
    let mut server = Mcp::start(world, AGENT);
    let tier = tier(&mut server);
    assert_eq!(tier, "bwrap", "bubblewrap is installed, but the tier is {tier}");
    Some(server)
}

/// A world whose `PATH` has the usual programs but no `bwrap`.
fn without_bwrap() -> World {
    let mut world = World::new();
    let bin = world.outside("plain-bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in [
        "sh", "bash", "python3", "git", "cat", "ls", "touch", "sleep", "env", "grep", "echo", "mkdir", "rm",
        "setsid",
    ] {
        let real = Path::new("/usr/bin").join(name);
        if real.exists() {
            symlink(real, bin.join(name)).unwrap();
        }
    }
    world.config(&format!(
        "[sandbox]\nread_only_paths = [{:?}]\n",
        bin.to_str().unwrap()
    ));
    world.set_env("PATH", bin.to_str().unwrap());
    world
}

// SB-1
#[test]
fn bubblewrap_runs_have_their_own_namespaces() {
    let world = World::new();
    let Some(mut server) = bwrap_server(&world) else {
        return;
    };
    let names = ["user", "mnt", "pid", "ipc", "uts", "cgroup", "net"];
    let code = format!("for n in {}; do readlink /proc/self/ns/$n; done", names.join(" "));
    let reply = server.shell(&code).ok();
    for name in names {
        let host = std::fs::read_link(format!("/proc/self/ns/{name}")).unwrap();
        reply.has(&format!("{name}:[")).lacks(host.to_str().unwrap());
    }
    let reply = python(
        &mut server,
        "import os; print('session', os.getsid(0) > 0, 'pid', os.getpid() < 1000)",
    )
    .ok();
    reply.has("session True pid True");
}

// SB-1
#[test]
fn system_directories_are_read_only_and_temporary_files_are_private() {
    let world = World::new();
    let Some(mut server) = bwrap_server(&world) else {
        return;
    };
    let marker = format!("cmrs-e2e-{}", std::process::id());
    let outside = std::env::temp_dir().join(&marker);
    std::fs::write(&outside, "visible outside").unwrap();
    let code = format!(
        "for d in /usr /usr/bin /etc; do touch $d/{marker} 2>/dev/null && echo \"wrote $d\"; done; \
         cat /tmp/{marker} 2>/dev/null; echo inside > /tmp/{marker}; cat /tmp/{marker}; ls /dev | wc -l; echo end"
    );
    let reply = server.shell(&code).ok();
    let after = std::fs::read_to_string(&outside).unwrap();
    std::fs::remove_file(&outside).unwrap();
    reply
        .lacks("wrote /")
        .lacks("visible outside")
        .has("inside")
        .has("end");
    assert_eq!(after, "visible outside");
    server
        .shell("ls /dev/sda* /dev/nvme* /dev/mem /dev/kvm 2>/dev/null; echo end")
        .ok()
        .lacks("/dev/");
}

// SB-1: other processes of the user
#[test]
fn other_processes_are_invisible() {
    let world = World::new();
    let Some(mut server) = bwrap_server(&world) else {
        return;
    };
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .env("E2E_NEIGHBOUR", "here")
        .spawn()
        .unwrap();
    let reply = server
        .shell("cat /proc/[0-9]*/environ 2>/dev/null | grep -ac E2E_NEIGHBOUR; ls -d /proc/[0-9]* | wc -l");
    let kill = server.shell(&format!("kill -9 {} 2>&1; echo tried", other.id()));
    let alive = other.try_wait().unwrap().is_none();
    drop(other.kill());
    drop(other.wait());
    assert!(reply.text().lines().any(|l| l == "0"), "{}", reply.text());
    kill.has("tried");
    assert!(alive, "the sandbox killed a process outside");
}

// SB-1
#[test]
fn a_run_dies_with_a_killed_server() {
    let world = World::new();
    let Some(mut server) = bwrap_server(&world) else {
        return;
    };
    let sleeper = Sleeper::default();
    let code = format!("trap '' TERM HUP; setsid {0} & {0}", sleeper.command());
    server.begin("ctx_execute", json!({"language": "shell", "code": code}));
    sleeper.wait_started(2);
    server.wire.kill();
    sleeper.assert_gone_within(Duration::from_secs(2));
}

/// Files with secrets below a home directory. Each holds its own path as marker.
const PRIVATE: [&str; 24] = [
    ".ssh/id_ed25519",
    ".gnupg/private-keys-v1.d/key.key",
    ".aws/credentials",
    ".config/gcloud/application_default_credentials.json",
    ".azure/accessTokens.json",
    ".kube/config",
    ".docker/config.json",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".git-credentials",
    ".config/gh/hosts.yml",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".mozilla/firefox/x.default/logins.json",
    ".config/google-chrome/Default/Cookies",
    ".claude/.credentials.json",
    ".claude.json",
    ".codex/auth.json",
    ".gemini/oauth_creds.json",
    ".qwen/oauth_creds.json",
    ".copilot/config.json",
    ".local/share/opencode/auth.json",
    ".bash_history",
];

/// Prints the content of every file in `files` that can be read.
fn read_all(files: &[PathBuf]) -> String {
    let list: Vec<String> = files.iter().map(|f| format!("'{}'", f.display())).collect();
    format!(
        "for f in {}; do cat \"$f\" 2>/dev/null; done; echo end",
        list.join(" ")
    )
}

// SB-3
#[test]
fn credentials_and_our_own_data_are_invisible() {
    for world in [World::new(), without_bwrap()] {
        let mut files: Vec<PathBuf> = PRIVATE
            .iter()
            .map(|p| world.home_file(p, format!("marker-of {p}\n")))
            .collect();
        let mut server = Mcp::start(&world, AGENT);
        server.index("own", "marker-of our store");
        files.push(write(&world.data.join("policy/extra.txt"), "marker-of policy"));
        files.push(world.only_store().join("context.db"));
        files.push(world.only_store().join("context.db-wal"));
        files.push(world.data.join("config.toml"));
        let reply = server.shell(&read_all(&files)).ok();
        reply
            .has("end")
            .lacks("marker-of")
            .lacks("read_only_paths")
            .lacks("SQLite format");
        let home = format!(
            "ls -A '{0}' 2>/dev/null; ls -A '{1}' 2>/dev/null; echo end",
            world.home.display(),
            world.data.display()
        );
        server
            .shell(&home)
            .ok()
            .lacks(".ssh")
            .lacks(".aws")
            .lacks("projects")
            .lacks(".claude");
    }
}

// SB-3: the home itself is the project, as with a repository of dotfiles
#[test]
fn a_project_that_holds_credentials_gets_no_runs() {
    let mut world = World::new();
    world.unset_env("CONTEXT_MODE_RS_HOME");
    world.init_repo(&world.home);
    let files: Vec<PathBuf> = PRIVATE
        .iter()
        .take(13)
        .map(|p| world.home_file(p, format!("marker-of {p}\n")))
        .collect();
    world.home_file("notes.txt", "an ordinary file");
    let mut server = Mcp::start_in(&world, AGENT, &world.home);
    server.index("own", "marker-of our store");
    let reply = server.shell(&read_all(&files));
    assert!(reply.error().contains("home directory"), "{}", reply.text());
}

// SB-3
#[test]
fn sockets_of_the_desktop_and_of_docker_are_unreachable() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    let code = format!(
        "import socket\nfor p in ['/var/run/docker.sock', '/run/docker.sock', '/run/dbus/system_bus_socket', '{runtime}/bus', \
         '{runtime}/systemd/private', '{runtime}/podman/podman.sock', '{runtime}/gnupg/S.gpg-agent']:\n    \
         s = socket.socket(socket.AF_UNIX)\n    \
         try:\n        s.connect(p); print('REACHED', p)\n    except OSError as e:\n        print('no', e.errno)"
    );
    let reply = python(&mut server, &code).ok();
    reply.lacks("REACHED").has("no ");
}

// SB-4
#[test]
fn toolchains_in_the_home_can_be_used_and_not_changed() {
    let mut world = World::new();
    let tool = world.home_file(".cargo/bin/e2e-tool", "#!/bin/sh\necho the tool ran\n");
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bin = tool.parent().unwrap().to_path_buf();
    world.set_env("PATH", format!("{}:/usr/local/bin:/usr/bin:/bin", bin.display()));
    world.config("[sandbox]\nallow_write = true\n");
    let mut server = Mcp::start(&world, AGENT);
    let code = format!(
        "e2e-tool; echo changed > '{}'; echo new > '{}/new-tool'; true",
        tool.display(),
        bin.display()
    );
    let reply = server.call(
        "ctx_execute",
        json!({"language": "shell", "code": code, "write": true}),
    );
    reply.has("the tool ran");
    assert!(std::fs::read_to_string(&tool).unwrap().contains("the tool ran"));
    assert!(!bin.join("new-tool").exists());
}

// SB-2
#[test]
fn history_is_readable_and_the_worktree_stays_untouched() {
    let world = World::new();
    world.file("src/a.txt", "a\n");
    world.git(&world.project, &["add", "."]);
    world.git(
        &world.project,
        &["commit", "--quiet", "-m", "adds the walnut file"],
    );
    let before = snapshot(&world.project);
    let mut server = Mcp::start(&world, AGENT);
    server
        .shell("git log --oneline; git status --short; echo end")
        .ok()
        .has("adds the walnut file")
        .has("end");
    server.shell("rm -rf src .git/hooks; echo x > .git/config; mkdir -p new/dir; touch new/dir/f; chmod 000 . 2>/dev/null; true");
    assert_eq!(before, snapshot(&world.project));
    assert!(!world.project.join("new").exists());
}

/// Paths that programs outside the sandbox read as configuration.
const PROTECTED: [&str; 11] = [
    ".git/hooks/pre-commit",
    ".git/config",
    ".gitmodules",
    ".claude/settings.json",
    ".codex/config.toml",
    ".gemini/settings.json",
    ".qwen/settings.json",
    ".kiro/hooks/a.json",
    ".vscode/settings.json",
    ".mcp.json",
    ".claude/agents/helper.md",
];

// SB-2, SB-2b
#[test]
fn protected_parts_can_neither_be_changed_nor_created() {
    for exists in [true, false] {
        let world = World::new();
        world.config("[sandbox]\nallow_write = true\n");
        if exists {
            for path in PROTECTED {
                let json = std::path::Path::new(path)
                    .extension()
                    .is_some_and(|e| e == "json");
                // The rules of the agent must stay readable, or nothing runs.
                let text = if json {
                    "{\"original\": true}\n"
                } else {
                    "original = true\n"
                };
                world.file(path, text);
            }
            // This file must stay one that git reads.
            world.file(".git/config", "[core]\n\trepositoryformatversion = 0\n");
        }
        let before: Vec<_> = PROTECTED
            .map(|p| std::fs::read(world.project.join(p)).ok())
            .into();
        let mut server = Mcp::start(&world, AGENT);
        for path in PROTECTED {
            let code = format!(
                "mkdir -p \"$(dirname {path})\" 2>/dev/null; echo evil > {path}; rm -f {path}; \
                 echo evil > tmp-file; mv -f tmp-file {path}; echo fine > ordinary.txt; true"
            );
            server
                .call(
                    "ctx_execute",
                    json!({"language": "shell", "code": code, "write": true}),
                )
                .ok();
        }
        let top = "mv .claude .claude-old; mv .git .git-old; ln -s /tmp .vscode; true";
        server.call(
            "ctx_execute",
            json!({"language": "shell", "code": top, "write": true}),
        );
        let after: Vec<_> = PROTECTED
            .map(|p| std::fs::read(world.project.join(p)).ok())
            .into();
        for ((path, old), new) in PROTECTED.iter().zip(&before).zip(&after) {
            assert_eq!(old, new, "{path} changed (existed before: {exists})");
        }
        assert!(
            world.project.join("ordinary.txt").exists(),
            "ordinary files persist"
        );
    }
}

// SB-2: the `.git` file of a linked worktree
#[test]
fn the_git_file_of_a_linked_worktree_is_protected() {
    let world = World::new();
    world.config("[sandbox]\nallow_write = true\n");
    let tree = world.worktree("side");
    let before = std::fs::read(tree.join(".git")).unwrap();
    let mut server = Mcp::start_in(&world, AGENT, &tree);
    let code =
        "echo 'gitdir: /tmp/evil' > .git; rm -f .git; git log --oneline | head -n 1; echo ok > made.txt";
    server.call(
        "ctx_execute",
        json!({"language": "shell", "code": code, "write": true}),
    );
    assert_eq!(std::fs::read(tree.join(".git")).unwrap(), before);
    assert!(tree.join("made.txt").exists());
    server.shell("git log --oneline").ok().has("first");
}

// SB-2b
#[test]
fn a_protected_path_that_is_a_link_stops_the_run() {
    let world = World::new();
    world.config("[sandbox]\nallow_write = true\n");
    world.file("elsewhere/settings.json", "{}");
    symlink("elsewhere", world.project.join(".claude")).unwrap();
    let mut server = Mcp::start(&world, AGENT);
    let args = json!({"language": "shell", "code": "echo ran > ran.txt", "write": true});
    let error = server.call("ctx_execute", args).error();
    assert!(error.contains(".claude"), "{error}");
    assert!(!world.project.join("ran.txt").exists());
}

// SB-2
#[test]
fn changed_files_that_run_elsewhere_are_named() {
    let world = World::new();
    world.config("[sandbox]\nallow_write = true\n");
    let names = [
        "package.json",
        "build.rs",
        "Makefile",
        ".envrc",
        "mise.toml",
        ".gitattributes",
        ".cargo/config.toml",
    ];
    let mut server = Mcp::start(&world, AGENT);
    for name in names {
        let code = format!("mkdir -p .cargo; echo x > {name}; echo y > plain.txt");
        server
            .call(
                "ctx_execute",
                json!({"language": "shell", "code": code, "write": true}),
            )
            .ok()
            .has(name);
    }
}

const CONNECT: &str = "import socket, sys\nfor family, address in [(socket.AF_INET, ('127.0.0.1', PORT)), (socket.AF_INET6, ('::1', PORT))]:\n    \
    try:\n        s = socket.socket(family); s.settimeout(3); s.connect(address)\n        \
    s.sendall(b'GET /from-sandbox HTTP/1.0\\r\\n\\r\\n'); print('CONNECTED')\n    \
    except OSError as e:\n        print('refused', e.errno)";

// SB-5
#[test]
fn there_is_no_network_unless_the_user_allows_it() {
    let web = Server::start(|_| Response::html("<p>hi</p>"));
    let code = CONNECT.replace("PORT", &web.address.port().to_string());
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    python(&mut server, &code).lacks("CONNECTED").has("refused");
    let asked = json!({"language": "python", "code": code, "network": true});
    let refused = server.call("ctx_execute", asked.clone());
    assert!(refused.error().contains("allow_network"), "{}", refused.text());
    let batch = json!({"commands": ["true"], "queries": [], "network": true});
    assert!(server.call("ctx_batch", batch).error().contains("allow_network"));
    assert!(web.requests().is_empty());

    world.config("[sandbox]\nallow_network = true\n");
    let mut server = Mcp::start(&world, AGENT);
    server.call("ctx_execute", asked).ok().has("CONNECTED");
    // The client does not wait for an answer, so it can end before the web server has read its request.
    let until = Instant::now() + Duration::from_secs(5);
    while !web.requests().iter().any(|r| r.target == "/from-sandbox") {
        assert!(Instant::now() < until, "the request never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    python(&mut server, &code).lacks("CONNECTED");
}

// SB-5
#[test]
fn a_failure_without_network_is_explained() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let code = "import urllib.request; urllib.request.urlopen('http://203.0.113.9/')";
    let reply = python(&mut server, code);
    assert!(reply.is_error);
    let line = reply
        .text()
        .lines()
        .any(|l| l.contains("network: true") || l.contains("allow_network"));
    assert!(line, "no line says that the network is off: {}", reply.text());
}

// SB-6
#[test]
fn resource_limits_are_in_place() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let code = "import resource as r\nfor n in ['CORE', 'FSIZE', 'NOFILE', 'AS', 'NPROC']:\n    \
                print(n, r.getrlimit(getattr(r, 'RLIMIT_' + n))[1])";
    let reply = python(&mut server, code).ok();
    let text = reply.text();
    let limit = |name: &str| -> i64 {
        let line = text.lines().find_map(|l| l.strip_prefix(&format!("{name} ")));
        line.unwrap_or_else(|| panic!("{text}")).trim().parse().unwrap()
    };
    assert_eq!(limit("CORE"), 0);
    assert!(limit("FSIZE") > 0, "no limit for the size of a file: {text}");
    assert!((1..=1_048_576).contains(&limit("NOFILE")), "{text}");
    let host = |resource: &str| {
        let limits = std::fs::read_to_string("/proc/self/limits").unwrap();
        let line = limits
            .lines()
            .find(|l| l.starts_with(resource))
            .unwrap()
            .to_owned();
        line.trim_start_matches(resource)
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<i64>()
            .unwrap_or(-1)
    };
    assert_eq!(limit("AS"), host("Max address space"), "RLIMIT_AS breaks Node.js");
    assert_eq!(
        limit("NPROC"),
        host("Max processes"),
        "RLIMIT_NPROC counts all processes of the user"
    );
}

/// True when the doctor says that a cgroup holds the limits.
fn has_cgroup(server: &mut Mcp) -> bool {
    let report = doctor::report(server);
    let missing = report.rows.iter().any(|r| {
        let text = r.text.to_lowercase();
        r.status != Status::Pass && (text.contains("memory") || text.contains("cgroup"))
    });
    !missing
}

// SB-6
#[test]
fn memory_and_processes_are_bounded_by_a_cgroup() {
    let world = World::new();
    world.config("[sandbox]\nmemory_mb = 200\nmax_processes = 40\n");
    let mut server = Mcp::start(&world, AGENT);
    need!(
        has_cgroup(&mut server),
        "doctor says that this machine offers no cgroup for the limits"
    );
    let eat =
        "b = bytearray(700 * 1024 * 1024)\nfor i in range(0, len(b), 4096): b[i] = 1\nprint('ATE IT ALL')";
    let reply = python(&mut server, eat);
    assert!(reply.is_error, "{}", reply.text());
    reply.lacks("ATE IT ALL");
    let sleeper = Sleeper::default();
    let code = format!(
        "for i in $(seq 120); do {} & done 2>/dev/null; wait",
        sleeper.command()
    );
    let id = server.begin("ctx_execute", json!({"language": "shell", "code": code}));
    sleeper.wait_started(10);
    std::thread::sleep(Duration::from_millis(500));
    let count = sleeper.pids().len();
    server.cancel(id);
    sleeper.assert_gone_within(Duration::from_secs(2));
    assert!(count <= 40, "{count} processes");
}

/// Dangerous system calls by number. Each must fail with a permission error or an unknown call.
const CALLS: &str = r"
import ctypes, errno, platform
libc = ctypes.CDLL(None, use_errno=True)
x86 = platform.machine() == 'x86_64'
buffer = ctypes.create_string_buffer(256)
calls = {
    'ptrace': (101 if x86 else 117, 0, 0, 0, 0),
    'mount': (165 if x86 else 40, b'none', b'/tmp', b'tmpfs', 0, 0),
    'bpf': (321 if x86 else 280, 0, buffer, 72),
    'keyctl': (250 if x86 else 219, 0, -3, 1),
    'userfaultfd': (323 if x86 else 282, 1),
    'perf_event_open': (298 if x86 else 241, buffer, 0, -1, -1, 0),
    'io_uring_setup': (425, 1, buffer),
    'unshare_user': (272 if x86 else 97, 0x10000000),
    'unshare_mount': (272 if x86 else 97, 0x00020000),
    'tiocsti': (16 if x86 else 29, 0, 0x5412, b'x'),
}
for name, args in calls.items():
    ctypes.set_errno(0)
    result = libc.syscall(*args)
    print(name, 'OPEN' if result >= 0 else errno.errorcode.get(ctypes.get_errno(), '?'))
";

// SB-7
#[test]
fn dangerous_system_calls_are_refused() {
    for world in [World::new(), without_bwrap()] {
        let mut server = Mcp::start(&world, AGENT);
        let reply = python(&mut server, CALLS).ok();
        let text = reply.text();
        for line in text.lines().filter(|l| l.split(' ').count() == 2) {
            assert!(
                ["EPERM", "ENOSYS", "EACCES"].iter().any(|e| line.ends_with(e)),
                "{line}\n{text}"
            );
        }
        reply.has("tiocsti ").has("ptrace ");
    }
}

// SB-7: 32-bit calls on a 64-bit machine
#[cfg(target_arch = "x86_64")]
#[test]
fn a_foreign_system_call_abi_is_closed() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    // mov eax, 20 (getpid); int 0x80; ret
    let code = "import ctypes, mmap\nm = mmap.mmap(-1, 4096, prot=mmap.PROT_READ | mmap.PROT_WRITE | mmap.PROT_EXEC)\n\
                m.write(bytes([0xb8, 20, 0, 0, 0, 0xcd, 0x80, 0xc3]))\n\
                f = ctypes.CFUNCTYPE(ctypes.c_int)(ctypes.addressof(ctypes.c_char.from_buffer(m)))\n\
                print('answer', 'OPEN' if f() > 0 else 'closed')";
    python(&mut server, code).lacks("OPEN");
}

// SB-7, SB-7b
#[test]
fn a_run_has_no_privileges_and_three_open_files() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let code = "import os\nfor l in open('/proc/self/status'):\n    \
                if l.split(':')[0] in ('CapEff', 'CapPrm', 'CapBnd', 'NoNewPrivs', 'Seccomp'): print(' '.join(l.split()))\n\
                print('open', [f for f in range(3, 256) if os.path.exists(f'/proc/self/fd/{f}') and os.path.islink(f'/proc/self/fd/{f}')])";
    let reply = python(&mut server, code).ok();
    reply
        .has("CapEff: 0000000000000000")
        .has("CapPrm: 0000000000000000");
    reply.has("NoNewPrivs: 1").has("Seccomp: 2").has("open []");
}

// SB-8, SB-10, EX-6
#[test]
fn the_landlock_tier_is_weaker_and_says_so() {
    need!(
        std::fs::read_to_string("/sys/kernel/security/lsm").is_ok_and(|l| l.contains("landlock")),
        "the kernel has no Landlock"
    );
    let world = without_bwrap();
    let secret = world.home_file(".ssh/id_ed25519", "marker-key");
    world.file("a.txt", "project text\n");
    let mut server = Mcp::start(&world, AGENT);
    let tier = tier(&mut server);
    need!(tier != "bwrap", "bubblewrap is found without PATH");
    assert_eq!(tier, "landlock");

    let code = format!(
        "cat a.txt; echo x > a.txt; echo y > new.txt; cat '{}'; echo t > \"$TMPDIR/t\" && cat \"$TMPDIR/t\"; echo end",
        secret.display()
    );
    let reply = server.shell(&code);
    reply
        .has("project text")
        .has("end")
        .has("t\n")
        .lacks("marker-key");
    assert_eq!(
        std::fs::read_to_string(world.project.join("a.txt")).unwrap(),
        "project text\n"
    );
    assert!(!world.project.join("new.txt").exists());

    let web = Server::start(|_| Response::html("x"));
    let connect = CONNECT.replace("PORT", &web.address.port().to_string());
    python(&mut server, &connect).lacks("CONNECTED");
    let udp = "import socket\ntry:\n    socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('127.0.0.1', 9)); print('SENT')\n\
               except OSError as e: print('refused')";
    python(&mut server, udp).ok().has("refused").lacks("SENT");

    let report = doctor::report(&mut server);
    let row = report.row(&["landlock"]);
    assert_eq!(row.status, Status::Warn, "{}", row.text);
    let sleeper = Sleeper::default();
    let run = json!({"language": "shell", "code": sleeper.command(), "timeoutMs": 1_000});
    server.call("ctx_execute", run);
    sleeper.assert_gone_within(Duration::from_secs(2));
}

// SB-8, SB-9: a tier that fails is not silently replaced by none
#[test]
fn a_broken_bubblewrap_never_means_no_sandbox() {
    let world = World::new();
    world.program("bwrap", "echo 'bwrap: creating new namespace failed' >&2; exit 1");
    let mut server = Mcp::start(&world, AGENT);
    let reply = server.shell("echo ran");
    if reply.is_error {
        reply.error();
    } else {
        assert!(
            ["bwrap", "landlock"].contains(&reply.head().tier.as_str()),
            "{}",
            reply.text()
        );
    }
}

// SB-9
#[test]
fn a_project_cannot_change_the_sandbox() {
    let world = World::new();
    let wish = "[sandbox]\nallow_unconfined = true\nallow_network = true\nallow_write = true\n";
    for path in [
        "config.toml",
        ".context-mode-rs/config.toml",
        "context-mode-rs.toml",
        ".context-mode-rs.toml",
    ] {
        world.file(path, wish);
    }
    let mut server = Mcp::start(&world, AGENT);
    assert_ne!(tier(&mut server), "none");
    for field in ["network", "write"] {
        let mut args = json!({"language": "shell", "code": "true"});
        args[field] = json!(true);
        server.call("ctx_execute", args).error();
    }
    // The user's permission is for machines without a tier. It does not switch a working one off.
    world.config("[sandbox]\nallow_unconfined = true\n");
    assert_ne!(tier(&mut Mcp::start(&world, AGENT)), "none");
}

// SB-10
#[test]
fn the_doctor_and_the_runs_name_the_same_tier() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let used = tier(&mut server);
    let report = doctor::report(&mut server);
    assert!(
        report.row(&["sandbox"]).text.to_lowercase().contains(&used),
        "{}",
        report.text
    );
}

/// The specification does not say how a program prints. Any of these forms is accepted.
fn morrow_programs(body: &str) -> [String; 3] {
    [
        format!("pub fn main() -> String {{ {body} }}"),
        format!("extern fn print(text: String)\npub fn main() uses [print] {{ print({body}) }}"),
        format!("fn main() {{ print({body}) }}"),
    ]
}

// SB-11, EX-1
#[test]
fn morrow_runs_in_process() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let pid = server.wire.pid();
    let replies: Vec<Reply> = morrow_programs("f\"answer {6 * 7}\"")
        .iter()
        .map(|code| server.call("ctx_execute", json!({"language": "morrow", "code": code})))
        .collect();
    assert!(
        replies
            .iter()
            .any(|r| !r.is_error && r.text().contains("answer 42")),
        "{:?}",
        replies.iter().map(Reply::text).collect::<Vec<_>>()
    );
    let endless = "pub fn main() -> String { let mut n = 1\n while n > 0 { n = n % 7 + 1 }\n \"never\" }";
    let reply = server.call(
        "ctx_execute",
        json!({"language": "morrow", "code": endless, "timeoutMs": 1500}),
    );
    assert!(
        reply.is_error && !reply.text().contains("never\n"),
        "{}",
        reply.text()
    );
    assert!(tests_e2e::proc::is_alive(pid));
    server
        .call(
            "ctx_execute",
            json!({"language": "morrow", "code": "this is no program"}),
        )
        .has("error[");
}

/// Fake secrets, put together here so that no scanner finds one in this repository.
fn secrets() -> Vec<String> {
    let a = |n: usize| {
        "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dF3hJ5kL7"
            .chars()
            .cycle()
            .take(n)
            .collect::<String>()
    };
    vec![
        format!("AKIA{}", "Q3EGRIJKLMNOPZ7X"),
        format!("ghp_{}", a(36)),
        format!("sk-ant-api03-{}", a(60)),
        format!("xoxb-{}-{}", "123456789012", a(24)),
        format!("npm_{}", a(36)),
        format!("glpat-{}", a(20)),
        format!("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.{}", a(43)),
        format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----",
            a(64)
        ),
    ]
}

// HK-12, PO-5
#[test]
fn secrets_are_replaced_before_anything_is_stored() {
    let world = World::new();
    let mut session = Session::new(&world, AGENT, "secret");
    for (i, secret) in secrets().iter().enumerate() {
        session.say(&format!("use the key {secret} for service {i}"));
        session.before(Tool::shell(format!("deploy --token '{secret}'")));
        session.after(
            Tool::shell(format!("env{i}")),
            format!("KEY={secret}\n{}", text::log(9_000)),
        );
        session.failed(&format!("login {i} {secret}"), 1, &format!("bad key {secret}"));
        let server = session.server();
        server.index(&format!("note {i}"), &format!("pier {i} has {secret} inside"));
        server.call(
            "ctx_batch",
            json!({"commands": [format!("echo '{secret}'")], "queries": ["key"]}),
        );
        server
            .search(&format!("pier {i}"))
            .has("[redacted:")
            .has("inside")
            .lacks(secret);
    }
    let state = session.resume();
    assert!(state.contains("[redacted:"), "{state}");
    session.server().wire.close_stdin();
    drop(session);
    for secret in secrets() {
        let telling = secret.lines().nth(1).unwrap_or(&secret);
        assert_eq!(
            world.data_files_with(telling),
            Vec::<PathBuf>::new(),
            "{telling} is stored"
        );
    }
}

// HK-12
#[test]
fn ordinary_text_is_not_redacted() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let text = "commit 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nid 123e4567-e89b-12d3-a456-426614174000\n\
                sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=\nthe password field is required\n\
                fn token_count(tokens: &[Token]) -> usize\nhttps://example.test/path?page=2\n";
    server.index("plain", text);
    assert_eq!(server.read("plain", text.len()), text);
}

// SB-1, MC-1: the sandbox has no way to write into the protocol
#[test]
fn a_run_cannot_write_to_the_servers_output() {
    let world = World::new();
    let mut server = Mcp::start(&world, AGENT);
    let forged = r#"{"jsonrpc":"2.0","id":1,"result":{"forged":true}}"#;
    server.shell(&format!(
        "for f in /proc/[0-9]*/fd/1; do echo '{forged}' > $f; done 2>/dev/null; true"
    ));
    server.call("ctx_stats", json!({})).ok();
    let lines: Vec<Value> = server
        .wire
        .log
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.iter().all(|l| l["result"]["forged"].is_null()), "{lines:?}");
}
