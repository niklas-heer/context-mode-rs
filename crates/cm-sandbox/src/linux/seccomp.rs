//! System call filters (SB-7). Everything is allowed except what is listed here.
//!
//! Several small filters instead of one, because each has its own error number. The kernel applies the strictest
//! answer of all filters.

use std::collections::BTreeMap;

use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen as Len, SeccompCmpOp as Op, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch, sock_filter,
};

use super::frame::Seccomp;

/// Debugging, mounts, keys, kernel interfaces with a history of holes, and handles that bypass mounts.
const FORBIDDEN: &[i64] = &[
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_kcmp,
    libc::SYS_pidfd_getfd,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fspick,
    libc::SYS_mount_setattr,
    OPEN_TREE_ATTR,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_keyctl,
    libc::SYS_open_by_handle_at,
    libc::SYS_fanotify_init,
    libc::SYS_kexec_load,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_acct,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_reboot,
    libc::SYS_syslog,
    libc::SYS_quotactl,
    libc::SYS_settimeofday,
    libc::SYS_clock_settime,
    libc::SYS_adjtimex,
    libc::SYS_clock_adjtime,
    libc::SYS_sethostname,
    libc::SYS_setdomainname,
    libc::SYS_nfsservctl,
    libc::SYS_vhangup,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    libc::SYS_kexec_file_load,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_iopl,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_ioperm,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_modify_ldt,
];

/// Programs fall back to an older call when the kernel does not know these. The flags of `clone3` are in memory,
/// where a filter cannot see them, and `io_uring` would open sockets behind the filter's back.
const UNKNOWN: &[i64] = &[
    libc::SYS_clone3,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
];

/// Changes that Landlock does not see.
const METADATA: &[i64] = &[
    libc::SYS_fchmod,
    libc::SYS_fchmodat,
    FCHMODAT2,
    libc::SYS_fchown,
    libc::SYS_fchownat,
    libc::SYS_utimensat,
    libc::SYS_setxattr,
    libc::SYS_lsetxattr,
    libc::SYS_fsetxattr,
    libc::SYS_removexattr,
    libc::SYS_lremovexattr,
    libc::SYS_fremovexattr,
    SETXATTRAT,
    REMOVEXATTRAT,
    FILE_SETATTR,
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmctl,
    libc::SYS_semget,
    libc::SYS_semctl,
    libc::SYS_msgget,
    libc::SYS_msgctl,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_chmod,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_chown,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_lchown,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_utime,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_utimes,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_futimesat,
];

// Newer than the `libc` crate. These numbers are the same on every architecture.
const FCHMODAT2: i64 = 452;
const SETXATTRAT: i64 = 463;
const REMOVEXATTRAT: i64 = 466;
const OPEN_TREE_ATTR: i64 = 467;
const FILE_SETATTR: i64 = 469;

const NAMESPACES: &[libc::c_int] = &[
    libc::CLONE_NEWNS,
    libc::CLONE_NEWCGROUP,
    libc::CLONE_NEWUTS,
    libc::CLONE_NEWIPC,
    libc::CLONE_NEWUSER,
    libc::CLONE_NEWPID,
    libc::CLONE_NEWNET,
];

/// Set in the number of every x32 call. They pass the architecture check of an x86-64 filter.
#[cfg(target_arch = "x86_64")]
const X32_BIT: u32 = 0x4000_0000;

/// The bits of a socket's type without its flags.
const SOCKET_KIND: u64 = 0xf;

type Rules = BTreeMap<i64, Vec<SeccompRule>>;

pub fn apply(rules: Seccomp) -> Result<(), String> {
    let filters = build(rules).map_err(|e| format!("the sandbox step `seccomp` failed: {e}"))?;
    for filter in filters {
        seccompiler::apply_filter(&filter).map_err(|e| format!("the sandbox step `seccomp` failed: {e}"))?;
    }
    Ok(())
}

fn build(rules: Seccomp) -> Result<Vec<BpfProgram>, seccompiler::BackendError> {
    let always = |calls: &[i64]| calls.iter().map(|c| (*c, Vec::new())).collect::<Rules>();
    let mut forbidden = always(FORBIDDEN);
    forbidden.insert(
        libc::SYS_clone,
        NAMESPACES
            .iter()
            .map(|flag| {
                let bit = u64::from(flag.cast_unsigned());
                when(&[(0, Op::MaskedEq(bit), bit)])
            })
            .collect::<Result<_, _>>()?,
    );
    forbidden.insert(
        libc::SYS_ioctl,
        vec![
            when(&[(1, Op::Eq, libc::TIOCSTI)])?,
            when(&[(1, Op::Eq, libc::TIOCLINUX)])?,
        ],
    );
    // Reading the personality and setting the normal one stay possible.
    forbidden.insert(
        libc::SYS_personality,
        vec![when(&[(0, Op::Ne, 0), (0, Op::Ne, 0xffff_ffff)])?],
    );
    if rules.no_namespaces {
        forbidden.extend(always(METADATA));
    }

    let family = |f: libc::c_int| u64::from(f.cast_unsigned());
    let mut known = vec![libc::AF_NETLINK, libc::AF_INET, libc::AF_INET6];
    if rules.unix {
        known.push(libc::AF_UNIX);
    }
    let others: Vec<_> = known.iter().map(|f| (0, Op::Ne, family(*f))).collect();
    let mut sockets = Rules::from([(libc::SYS_socket, vec![when(&others)?])]);
    if !rules.unix {
        // Half of a connected pair of datagram sockets can still send to any named socket.
        let pairs = [libc::SOCK_DGRAM, libc::SOCK_RAW]
            .map(|kind| when(&[(1, Op::MaskedEq(SOCKET_KIND), u64::from(kind.cast_unsigned()))]));
        let pairs = pairs.into_iter().collect::<Result<_, _>>()?;
        sockets.insert(libc::SYS_socketpair, pairs);
    }

    let mut filters = vec![
        filter(always(UNKNOWN), libc::ENOSYS)?,
        filter(sockets, libc::EAFNOSUPPORT)?,
        filter(forbidden, libc::EPERM)?,
    ];
    if !rules.internet {
        let internet = [libc::AF_INET, libc::AF_INET6];
        let refused = internet
            .iter()
            .map(|f| when(&[(0, Op::Eq, family(*f))]))
            .collect::<Result<_, _>>()?;
        filters.push(filter(
            Rules::from([(libc::SYS_socket, refused)]),
            libc::ENETUNREACH,
        )?);
    }
    #[cfg(target_arch = "x86_64")]
    filters.push(refuse_x32());
    Ok(filters)
}

/// All conditions hold. Comparisons use the lower 32 bits, like the kernel does for these arguments.
fn when(conditions: &[(u8, Op, u64)]) -> Result<SeccompRule, seccompiler::BackendError> {
    let conditions = conditions
        .iter()
        .map(|(arg, op, value)| SeccompCondition::new(*arg, Len::Dword, op.clone(), *value))
        .collect::<Result<_, _>>()?;
    SeccompRule::new(conditions)
}

/// The generated code first kills the process when the call comes through another architecture, such as ia32.
fn filter(rules: Rules, errno: libc::c_int) -> Result<BpfProgram, seccompiler::BackendError> {
    let arch: TargetArch = std::env::consts::ARCH.try_into()?;
    let deny = SeccompAction::Errno(errno.cast_unsigned());
    SeccompFilter::new(rules, SeccompAction::Allow, deny, arch)?.try_into()
}

#[cfg(target_arch = "x86_64")]
fn refuse_x32() -> BpfProgram {
    let op = |code: u32, jt, jf, k| sock_filter {
        code: u16::try_from(code).unwrap_or_default(),
        jt,
        jf,
        k,
    };
    vec![
        // Load the call number, which is the first field.
        op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
        op(libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K, 0, 1, X32_BIT),
        op(
            libc::BPF_RET | libc::BPF_K,
            0,
            0,
            libc::SECCOMP_RET_ERRNO | libc::EPERM.cast_unsigned(),
        ),
        op(libc::BPF_RET | libc::BPF_K, 0, 0, libc::SECCOMP_RET_ALLOW),
    ]
}
