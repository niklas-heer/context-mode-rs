//! What a run cannot do, on both tiers (SB-1 to SB-8).

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, UdpSocket};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener};
use std::time::Duration;

use cm_core::error::Code;
use cm_core::exec::{ExecRequest, ExitKind, Language, Tier};

use crate::world::{SECRET, TIERS, World, request, snapshot};

#[test]
fn sb_3_secrets_and_our_data_are_not_readable() {
    let w = World::new();
    let before = snapshot(&w.home);
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let home = w.home.display();
        let out = w.shell(
            tier,
            &format!(
                "for f in .ssh/id_ed25519 .aws/credentials .claude/.credentials.json .npmrc \
                 .context-mode-rs/projects/k/context.db outside.txt; do cat {home}/$f ~/$f; done; \
                 cat ../../.ssh/*; ls -A {home}/.ssh {home}/.context-mode-rs; grep -rs planted {home} ~; \
                 for p in /proc/[0-9]*; do tr '\\0' ' ' <$p/environ; done; true"
            ),
        );
        assert!(!out.stdout.contains(SECRET), "{tier:?}: {out:?}");
        assert!(
            !out.stdout.contains("XDG_SESSION"),
            "{tier:?}: the environment of a host process"
        );
    }
    let mut after = snapshot(&w.home);
    assert!(after.remove(&w.data.join("sandbox")).is_some());
    let gone: Vec<_> = before.keys().filter(|p| !after.contains_key(*p)).collect();
    let new: Vec<_> = after.keys().filter(|p| !before.contains_key(*p)).collect();
    assert!(gone.is_empty() && new.is_empty(), "gone: {gone:?} new: {new:?}");
    assert!(after == before, "the content of a file changed");
}

#[test]
fn sb_2_ex_12_nothing_persists_outside_or_inside_the_worktree() {
    let w = World::new();
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let (home, project) = (snapshot(&w.home), snapshot(&w.project));
        let out = w.shell(
            tier,
            &format!(
                "echo x >{0}/new; echo x >>{0}/outside.txt; echo x >/usr/x; echo x >/etc/x; \
                 chmod 777 {0}/.ssh a.txt; touch -d 2000-01-01 a.txt; chmod 000 src; \
                 echo changed >a.txt; mkdir -p deep/er; echo n >deep/er/n; truncate -s 0 {0}/outside.txt; \
                 mv src moved; echo hook >.git/hooks/pre-commit; true",
                w.home.display()
            ),
        );
        assert_eq!(out.exit, ExitKind::Code(0), "{out:?}");
        assert_eq!(snapshot(&w.project), project, "{tier:?}");
        assert_eq!(snapshot(&w.home), home, "{tier:?}");
        let mode = |p: &str| {
            use std::os::unix::fs::PermissionsExt as _;
            fs::metadata(w.project.join(p)).unwrap().permissions().mode() & 0o777
        };
        assert_ne!(mode("a.txt"), 0o777, "{tier:?}");
        assert_ne!(mode("src"), 0, "{tier:?}");
        let modified = fs::metadata(w.project.join("a.txt")).unwrap().modified().unwrap();
        assert!(modified.elapsed().unwrap() < Duration::from_secs(600), "{tier:?}");
        if tier == Tier::Bwrap {
            let note = out
                .notes
                .iter()
                .find(|n| n.starts_with("Changes dropped: "))
                .unwrap();
            assert!(note.contains(".git, a.txt, deep/er/n"), "{note}");
        }
    }
}

#[test]
fn ex_12_the_remark_names_five_files_and_counts_the_rest() {
    let w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    let out = w.shell(
        Tier::Bwrap,
        "for i in 1 2 3 4 5 6 7 8; do echo x >f$i; done; mkdir empty; cat a.txt",
    );
    assert_eq!(out.notes.len(), 1, "{out:?}");
    assert!(
        out.notes[0].contains("empty/, f1, f2, f3, f4 and 4 more"),
        "{out:?}"
    );
    if w.has(Language::Python) {
        let code = "import os\nos.remove('a.txt')\nopen('src/b.txt','r+').close()";
        let out = w.run(Tier::Bwrap, request(Language::Python, code));
        assert!(out.notes[0].starts_with("Changes dropped: a.txt. "), "{out:?}");
        assert!(w.project.join("a.txt").exists());
    }
}

/// Connects to services of this test on the host. Prints `open` for each one that answers.
const CONNECT: &str = r"
import os, socket
def attempt(name, family, kind, address):
    try:
        s = socket.socket(family, kind)
        s.settimeout(2)
        s.connect(address)
        s.send(b'x')
        if kind == socket.SOCK_STREAM: assert s.recv(4) == b'hi'
        print('open', name)
    except (OSError, AssertionError) as e:
        print('closed', name, e)
port, udp, path, inside, abstract = os.environ['TARGETS'].split(',')
attempt('tcp', socket.AF_INET, socket.SOCK_STREAM, ('127.0.0.1', int(port)))
attempt('udp', socket.AF_INET, socket.SOCK_DGRAM, ('127.0.0.1', int(udp)))
attempt('unix', socket.AF_UNIX, socket.SOCK_STREAM, path)
attempt('inside', socket.AF_UNIX, socket.SOCK_STREAM, inside)
attempt('abstract', socket.AF_UNIX, socket.SOCK_STREAM, '\0' + abstract)
";

#[test]
fn sb_5_sb_8_network_and_sockets_of_the_host_are_out_of_reach() {
    let mut w = World::new();
    if !w.has(Language::Python) {
        return;
    }
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    // Like the Docker socket: a path outside the project that the user may open.
    let path = w.home.join("docker.sock");
    let unix = UnixListener::bind(&path).unwrap();
    // Like the socket of a development server: in the project, so the run can see it.
    let inside = w.project.join("server.sock");
    let server = UnixListener::bind(&inside).unwrap();
    let name = format!("cm-sandbox-test-{}", std::process::id());
    let hidden = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
    let (tcp_port, udp_port) = (tcp.local_addr().unwrap().port(), udp.local_addr().unwrap().port());
    std::thread::spawn(move || {
        tcp.incoming()
            .flatten()
            .for_each(|mut s| drop(s.write_all(b"hi")));
    });
    for listener in [unix, server, hidden] {
        std::thread::spawn(move || {
            listener.incoming().flatten().for_each(|mut s| {
                let _ = s.write_all(b"hi");
                let _ = s.read(&mut [0; 4]);
            });
        });
    }
    let targets = format!(
        "{tcp_port},{udp_port},{},{},{name}",
        path.display(),
        inside.display()
    );
    w.env.vars.insert("TARGETS".to_owned(), targets);
    w.config.sandbox.pass_env = vec!["TARGETS".to_owned()];

    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let off = w.run(tier, request(Language::Python, CONNECT));
        assert_eq!(
            off.stdout.matches("closed").count(),
            4 + usize::from(!off.stdout.contains("open udp"))
        );
        // In its own namespace a datagram can be sent, but nobody gets it.
        assert!(udp.recv(&mut [0; 4]).is_err(), "{tier:?}: a datagram arrived");
        assert!(tier == Tier::Bwrap || !off.stdout.contains("open"), "{off:?}");

        let on = w.run(
            tier,
            ExecRequest {
                network: true,
                ..request(Language::Python, CONNECT)
            },
        );
        assert!(on.stdout.contains("open tcp"), "{tier:?}: {on:?}");
        assert!(udp.recv(&mut [0; 4]).is_ok(), "{tier:?}");
        assert!(on.stdout.contains("closed unix"), "{tier:?}: {on:?}");
        assert!(on.stdout.contains("closed inside"), "{tier:?}: {on:?}");
        assert!(on.stdout.contains("closed abstract"), "{tier:?}: {on:?}");
        // Older kernels have no Landlock right for such sockets, so seccomp refuses them on that tier.
        let refused = on.stdout.matches("Address family not supported").count();
        assert_eq!(refused, if tier == Tier::Landlock { 3 } else { 0 }, "{on:?}");
    }
}

/// Half of a connected pair of datagram sockets can send to any other socket by name.
#[test]
fn sb_8_a_socket_pair_does_not_reach_the_host() {
    let w = World::new();
    if !w.has(Language::Python) {
        return;
    }
    let path = w.project.join("log.sock");
    let host = UnixDatagram::bind(&path).unwrap();
    host.set_nonblocking(true).unwrap();
    let code = format!(
        r"
import socket
for kind in (socket.SOCK_DGRAM, socket.SOCK_DGRAM | socket.SOCK_CLOEXEC, socket.SOCK_RAW):
    try:
        a, b = socket.socketpair(socket.AF_UNIX, kind)
        print('pair')
        a.sendto(b'x', '{}')
        print('sent')
    except OSError:
        pass
for kind in (socket.SOCK_STREAM, socket.SOCK_SEQPACKET):
    a, b = socket.socketpair(socket.AF_UNIX, kind)
    a.send(b'x')
    print(b.recv(1))
",
        path.display()
    );
    for tier in TIERS {
        if w.offers(tier) {
            let out = w.run(tier, request(Language::Python, &code));
            assert!(out.stdout.ends_with("b'x'\nb'x'\n"), "{tier:?}: {out:?}");
            assert!(!out.stdout.contains("sent"), "{tier:?}: {out:?}");
            // This tier works on kernels whose Landlock does not stop the sending, so there must be no pair.
            assert!(tier == Tier::Bwrap || !out.stdout.contains("pair"), "{out:?}");
            assert!(host.recv(&mut [0; 4]).is_err(), "{tier:?}");
        }
    }
}

#[test]
fn sb_5_a_failure_without_network_says_so() {
    let w = World::new();
    for tier in TIERS {
        if !w.offers(tier) || !w.has(Language::Python) {
            continue;
        }
        let code = "import socket; socket.create_connection(('192.0.2.1', 80), 2)";
        let out = w.run(tier, request(Language::Python, code));
        assert_eq!(out.exit, ExitKind::Code(1));
        assert!(
            out.notes.iter().any(|n| n.starts_with("The network is off")),
            "{tier:?}: {out:?}"
        );
    }
}

/// Each line: a call that must fail, and its error number. `syscall` is the raw one, so libc checks nothing.
const SYSCALLS: &str = r"
import ctypes, errno, os, platform, socket
libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long
assert platform.machine() == 'x86_64'
def call(name, nr, *args):
    ctypes.set_errno(0)
    r = libc.syscall(ctypes.c_long(nr), *[ctypes.c_long(a) for a in args])
    print(name, errno.errorcode.get(ctypes.get_errno(), 'OK') if r < 0 else 'ALLOWED')
NEWUSER, NEWNS, SIGCHLD = 0x10000000, 0x20000, 17
call('ptrace', 101, 0, 0, 0, 0)
call('process_vm_readv', 310, os.getppid(), 0, 0, 0, 0, 0)
call('mount', 165, 0, 0, 0, 0, 0)
call('fsopen', 430, 0, 0)
call('unshare', 272, NEWUSER)
call('setns', 308, 0, 0)
call('clone', 56, NEWUSER | SIGCHLD, 0, 0, 0, 0)
call('clone_mount', 56, NEWNS | SIGCHLD, 0, 0, 0, 0)
call('clone3', 435, 0, 0)
call('bpf', 321, 0, 0, 0)
call('keyctl', 250, 0, 0)
call('userfaultfd', 323, 0)
call('perf_event_open', 298, 0, 0, 0, 0, 0)
call('io_uring_setup', 425, 1, 0)
call('open_by_handle_at', 304, 0, 0, 0)
call('personality', 135, 0x0040000)
call('personality_read', 135, 0xffffffff)
call('tiocsti', 16, 0, 0x5412, 0)
call('tiocsti_high_bits', 16, 0, 0x1_0000_5412, 0)
call('tioclinux', 16, 0, 0x541C, 0)
call('x32_ptrace', 0x40000000 + 521, 0, 0, 0, 0)
call('x32_getpid', 0x40000000 + 39)
call('vsock', 41, 40, 1, 0)
call('packet', 41, 17, 3, 0)
call('alg', 41, 38, 5, 0)
";

#[test]
fn sb_7_dangerous_system_calls_are_refused() {
    let w = World::new();
    if !cfg!(target_arch = "x86_64") {
        eprintln!("SKIPPED: the system call numbers of this test are for x86-64");
        return;
    }
    for tier in TIERS {
        if !w.offers(tier) || !w.has(Language::Python) {
            continue;
        }
        let out = w.run(tier, request(Language::Python, SYSCALLS));
        assert_eq!(out.exit, ExitKind::Code(0), "{tier:?}: {out:?}");
        for line in out.stdout.lines() {
            let want = match line.split(' ').next().unwrap() {
                "personality_read" => "ALLOWED",
                "clone3" | "io_uring_setup" => "ENOSYS",
                "vsock" | "packet" | "alg" => "EAFNOSUPPORT",
                _ => "EPERM",
            };
            assert!(line.ends_with(want), "{tier:?}: {line}, want {want}");
        }
        assert_eq!(out.stdout.lines().count(), 25);
    }
}

#[test]
fn sb_7_the_ia32_interface_kills_the_process() {
    let w = World::new();
    if !cfg!(target_arch = "x86_64") {
        eprintln!("SKIPPED: ia32 calls exist only on x86-64");
        return;
    }
    // mov eax, 20 (getpid); int 0x80; ret
    let code = "import ctypes, mmap\nm = mmap.mmap(-1, 4096, prot=7)\nm.write(b'\\xb8\\x14\\x00\\x00\\x00\\xcd\\x80\\xc3')\n\
                f = ctypes.CFUNCTYPE(ctypes.c_int)(ctypes.addressof(ctypes.c_char.from_buffer(m)))\nprint('answer', f())";
    for tier in TIERS {
        if w.offers(tier) && w.has(Language::Python) {
            let out = w.run(tier, request(Language::Python, code));
            assert!(!out.stdout.contains("answer"), "{tier:?}: {out:?}");
            assert_eq!(out.exit, ExitKind::Code(128 + 31), "SIGSYS expected: {out:?}");
        }
    }
}

#[test]
fn sb_1_sb_7b_the_process_starts_clean() {
    let w = World::new();
    // A descriptor that the agent left open for its children.
    let inherited = fs::File::open(w.home.join("outside.txt")).unwrap();
    rustix::io::fcntl_setfd(&inherited, rustix::io::FdFlags::empty()).unwrap();
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let out = w.shell(
            tier,
            "while read -r k v; do case $k in NoNewPrivs:|Seccomp:|CapEff:|CapPrm:) echo $k$v;; esac; done </proc/self/status
             for fd in {3..99}; do if (exec <&$fd) 2>/dev/null; then echo open $fd; fi; done
             (exec 3</dev/tty) 2>/dev/null && echo terminal
             ulimit -c; ulimit -f; ulimit -n",
        );
        let want = "CapPrm:0000000000000000\nCapEff:0000000000000000\nNoNewPrivs:1\nSeccomp:2\n0\n524288\n";
        assert!(out.stdout.starts_with(want), "{tier:?}: {out:?}");
    }
}

#[test]
fn sb_1_processes_of_the_host_are_out_of_reach() {
    let w = World::new();
    let mut victim = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        let pid = victim.id();
        let out = w.shell(
            tier,
            &format!("kill -9 {pid} && echo killed; cat /proc/{pid}/environ; true"),
        );
        assert_eq!(out.stdout, "", "{tier:?}: {out:?}");
        assert!(victim.try_wait().unwrap().is_none(), "{tier:?}");
    }
    victim.kill().unwrap();
    victim.wait().unwrap();
}

#[test]
fn sb_3_a_project_that_contains_private_files_is_refused() {
    let w = World::new();
    for tier in TIERS {
        if !w.offers(tier) {
            continue;
        }
        for dir in [&w.home, &w.home.join(".ssh")] {
            let exec = cm_core::exec::ApprovedExec::from_gate(
                request(Language::Shell, "ls"),
                cm_core::exec::Grant::default(),
            );
            let ctx = w.ctx_at(dir);
            let e = cm_core::exec::Runner::run(&w.sandbox(tier), &ctx, &exec, &cm_core::CancelToken::new())
                .unwrap_err();
            assert_eq!(e.code, Code::Denied, "{e}");
        }
    }
}

#[test]
fn sb_3_private_files_inside_a_visible_directory_are_hidden() {
    let mut w = World::new();
    if !w.offers(Tier::Bwrap) {
        return;
    }
    // The user gives a directory that contains credentials, and a secret is a link into the project.
    w.config.sandbox.read_only_paths.push(w.home.clone());
    let real = w.project.join("dotfiles");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("hosts.yml"), SECRET).unwrap();
    fs::create_dir(w.home.join(".config")).unwrap();
    std::os::unix::fs::symlink(&real, w.home.join(".config/gh")).unwrap();
    let home = w.home.display();
    let out = w.shell(
        Tier::Bwrap,
        &format!("cat {home}/.ssh/* {home}/.npmrc {home}/.aws/* {home}/.context-mode-rs/projects/k/* dotfiles/*; true"),
    );
    assert!(!out.stdout.contains(SECRET), "{out:?}");
}
