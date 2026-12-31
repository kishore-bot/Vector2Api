//! The system calls that the code may not make, as a BPF program of seccomp. It
//! is a list of refusals on top of the namespaces, not instead of them.

use libc::sock_filter;

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

/// Refused with EPERM.
const DENIED: &[libc::c_long] = &[
    // One process and one thread: `clone3` is below.
    libc::SYS_clone,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_fork,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_vfork,
    // No socket of any family: AF_VSOCK is not held by the network namespace.
    libc::SYS_socket,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // Memory that the limit of the address space does not count.
    libc::SYS_memfd_create,
    libc::SYS_memfd_secret,
    libc::SYS_shmget,
    libc::SYS_msgget,
    libc::SYS_semget,
    libc::SYS_mq_open,
    // New namespaces, mounts and other ways towards the kernel.
    libc::SYS_unshare,
    libc::SYS_setns,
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
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_open_by_handle_at,
];

/// The most instructions of the program.
pub(crate) const MOST: usize = 2 * DENIED.len() + 17;

const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
const EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
const AT_LEAST: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
const RETURN: u16 = (libc::BPF_RET | libc::BPF_K) as u16;

fn one(code: u16, jt: u8, jf: u8, k: u32) -> sock_filter {
    sock_filter { code, jt, jf, k }
}

fn errno(number: i32) -> sock_filter {
    one(RETURN, 0, 0, libc::SECCOMP_RET_ERRNO | number as u32)
}

/// Writes the program into `out`, without allocating, and gives its length.
pub(crate) fn program(out: &mut [sock_filter; MOST]) -> usize {
    let mut at = 0;
    let mut add = |next: sock_filter| {
        if let Some(place) = out.get_mut(at) {
            *place = next;
            at += 1;
        }
    };
    // `seccomp_data`: the number at 0, the architecture at 4.
    add(one(LOAD, 0, 0, 4));
    add(one(EQUAL, 1, 0, ARCH));
    add(one(RETURN, 0, 0, libc::SECCOMP_RET_KILL_PROCESS));
    add(one(LOAD, 0, 0, 0));
    // The x32 numbers of x86_64 would pass the list.
    #[cfg(target_arch = "x86_64")]
    {
        add(one(AT_LEAST, 0, 1, 0x4000_0000));
        add(errno(libc::EPERM));
    }
    // ENOSYS, so that the C library takes `clone`, which is refused.
    add(one(EQUAL, 0, 1, libc::SYS_clone3 as u32));
    add(errno(libc::ENOSYS));
    for &number in DENIED {
        add(one(EQUAL, 0, 1, number as u32));
        add(errno(libc::EPERM));
    }
    // The code must not switch off "die with the server": `prctl` with that
    // option is refused. The low half of the first argument is at 16.
    add(one(EQUAL, 0, 3, libc::SYS_prctl as u32));
    add(one(LOAD, 0, 0, 16));
    add(one(EQUAL, 0, 1, libc::PR_SET_PDEATHSIG as u32));
    add(errno(libc::EPERM));
    add(one(RETURN, 0, 0, libc::SECCOMP_RET_ALLOW));
    at
}
