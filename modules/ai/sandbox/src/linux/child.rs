//! The new process: PID 1 of its namespaces. It shuts itself in and becomes the
//! interpreter. The server has threads, so only raw system calls are made here:
//! nothing is allocated and nothing may panic. Each failed step is reported on
//! `status` and ends the process before any of the code runs.

use std::ffi::{CStr, c_void};
use std::ptr::null;

use super::plan::Plan;
use super::seccomp;

/// The steps, by the number that is reported.
pub(super) const STEPS: [&str; 16] = [
    "the streams", "setgroups", "the user map", "the group map", "making the mounts private", "the private root",
    "a folder", "a link", "a bind mount", "hiding a folder", "read-only mounts", "the work folder",
    "pivot_root", "a limit", "seccomp", "starting python",
];

const NO_ROOT: u64 = libc::MS_NOSUID | libc::MS_NODEV;

/// Ends the process and says which step failed, with its error number.
fn fail(status: i32, step: usize) -> ! {
    // SAFETY: plain writes of a buffer on the stack to the pipe of the parent.
    unsafe {
        let number = *libc::__errno_location();
        let mut report = [0u8; 5];
        report[0] = step as u8;
        report[1..].copy_from_slice(&number.to_le_bytes());
        libc::write(status, report.as_ptr().cast(), report.len());
        libc::_exit(127)
    }
}

fn check(result: i64, status: i32, step: usize) {
    if result < 0 {
        fail(status, step);
    }
}

unsafe fn put(path: &CStr, value: &[u8]) -> i64 {
    // SAFETY: the path ends in NUL and the value is a whole buffer.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd < 0 {
            return -1;
        }
        let written = libc::write(fd, value.as_ptr().cast(), value.len());
        libc::close(fd);
        if written == value.len() as isize { 0 } else { -1 }
    }
}

unsafe fn mount(source: *const libc::c_char, target: &CStr, kind: &CStr, flags: u64, data: &CStr) -> i64 {
    // SAFETY: every pointer is a NUL-ended text or null.
    let done = unsafe {
        libc::mount(source, target.as_ptr(), kind.as_ptr(), flags, data.as_ptr().cast::<c_void>())
    };
    i64::from(done)
}

/// Makes a mount and all below it read-only (Linux 5.12).
unsafe fn read_only(target: &CStr) -> i64 {
    // SAFETY: the structure lives for the call and its size is given.
    unsafe {
        let mut attr: libc::mount_attr = std::mem::zeroed();
        attr.attr_set = libc::MOUNT_ATTR_RDONLY | libc::MOUNT_ATTR_NOSUID;
        libc::syscall(
            libc::SYS_mount_setattr,
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::AT_RECURSIVE,
            &raw const attr,
            size_of::<libc::mount_attr>(),
        )
    }
}

unsafe fn exists_or(result: libc::c_int) -> i64 {
    // SAFETY: reads the error number of this thread.
    if result == 0 || unsafe { *libc::__errno_location() } == libc::EEXIST { 0 } else { -1 }
}

unsafe fn limit(resource: libc::__rlimit_resource_t, most: u64) -> i64 {
    let value = libc::rlimit { rlim_cur: most, rlim_max: most };
    // SAFETY: the structure lives for the call.
    i64::from(unsafe { libc::setrlimit(resource, &raw const value) })
}

/// Makes the private root, with only what `plan` names, and enters it.
unsafe fn enter(plan: &Plan, status: i32) {
    let none = c"";
    // SAFETY: all texts come from the plan, made before the clone.
    unsafe {
        check(put(c"/proc/self/setgroups", b"deny"), status, 1);
        check(put(c"/proc/self/uid_map", plan.uid_map.as_bytes()), status, 2);
        check(put(c"/proc/self/gid_map", plan.gid_map.as_bytes()), status, 3);
        libc::sethostname(c"sandbox".as_ptr(), 7);
        check(mount(null(), c"/", none, libc::MS_REC | libc::MS_PRIVATE, none), status, 4);
        let tmpfs = c"tmpfs".as_ptr();
        check(mount(tmpfs, &plan.root, c"tmpfs", NO_ROOT, c"size=1m,nr_inodes=1024,mode=0755"), status, 5);
        for folder in &plan.folders {
            check(exists_or(libc::mkdir(folder.as_ptr(), 0o755)), status, 6);
        }
        for (target, link) in &plan.links {
            check(i64::from(libc::symlink(target.as_ptr(), link.as_ptr())), status, 7);
        }
        for bind in &plan.binds {
            if !bind.folder {
                let fd = libc::open(bind.target.as_ptr(), libc::O_CREAT | libc::O_WRONLY | libc::O_CLOEXEC, 0o600);
                check(i64::from(fd), status, 8);
                libc::close(fd);
            }
            let flags = libc::MS_BIND | libc::MS_REC;
            check(mount(bind.source.as_ptr(), &bind.target, none, flags, none), status, 8);
        }
        for mask in &plan.masks {
            let flags = NO_ROOT | libc::MS_RDONLY;
            check(mount(tmpfs, mask, c"tmpfs", flags, c"size=4k,mode=0755"), status, 9);
        }
        check(read_only(&plan.root), status, 10);
        // The one place that can be written: its own, small, and gone with the process.
        check(mount(tmpfs, &plan.work, c"tmpfs", NO_ROOT, c"size=64m,nr_inodes=4096,mode=0777"), status, 11);
        check(i64::from(libc::chdir(plan.root.as_ptr())), status, 12);
        check(libc::syscall(libc::SYS_pivot_root, c".".as_ptr(), c".".as_ptr()), status, 12);
        // The old root lies over the new one; after this, no file of the host has a path.
        check(i64::from(libc::umount2(c".".as_ptr(), libc::MNT_DETACH)), status, 12);
        check(i64::from(libc::chdir(c"/work".as_ptr())), status, 12);
    }
}

/// Waits for the word of the server, which it gives only after this process asked to be
/// killed with it. No word: the server died before that, and nobody would kill this
/// process, so it ends here.
unsafe fn wait_for_server(life: i32) {
    let mut word = 0u8;
    // SAFETY: one byte on the stack; the descriptor is open.
    unsafe {
        let asked = libc::send(life, (&raw const word).cast(), 1, libc::MSG_NOSIGNAL);
        if asked != 1 || libc::recv(life, (&raw mut word).cast(), 1, 0) != 1 {
            libc::_exit(127);
        }
    }
}

/// Never returns: the interpreter takes the process over, or it ends. `life` is its
/// end of the line to the server.
pub(super) unsafe fn start(plan: &Plan, [input, out, err]: [i32; 3], status: i32, life: i32) -> ! {
    // SAFETY: the descriptors are open and above 2; the plan outlives the call.
    unsafe {
        for (from, to) in [(input, 0), (out, 1), (err, 2)] {
            check(i64::from(libc::dup2(from, to)), status, 0);
        }
        // No descriptor of the server (sockets, database files) reaches the code. Closed
        // now and not by the exec: the server's ends of the lines are among them, of this
        // run and of others, and they would keep a line open when the server is gone.
        // The two that stay are closed by the exec.
        let (first, second) = (status.min(life) as u32, status.max(life) as u32);
        for (from, to) in [(3, first - 1), (first + 1, second - 1), (second + 1, u32::MAX)] {
            if from <= to {
                check(libc::syscall(libc::SYS_close_range, from, to, 0), status, 0);
            }
        }
        libc::umask(0o022);
        enter(plan, status);
        for (resource, most) in [
            (libc::RLIMIT_AS, plan.memory),
            (libc::RLIMIT_CPU, plan.cpu),
            (libc::RLIMIT_NOFILE, 64),
            (libc::RLIMIT_FSIZE, 16 << 20),
            (libc::RLIMIT_CORE, 0),
        ] {
            check(limit(resource, most), status, 13);
        }
        // Killed with the thread that watches it, also when the server is killed.
        check(i64::from(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL)), status, 13);
        wait_for_server(life);
        // The server may hold signals back or ignore them; the code starts plain.
        // The system call itself: `signal` of the C library takes a lock for SIGABRT,
        // which another thread of the server may have held at the clone.
        let plain = [0u64; 4];
        for signal in 1..32 {
            libc::syscall(libc::SYS_rt_sigaction, signal, plain.as_ptr(), null::<u64>(), 8usize);
        }
        let mut empty: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut empty);
        libc::sigprocmask(libc::SIG_SETMASK, &raw const empty, std::ptr::null_mut());

        check(i64::from(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)), status, 14);
        let mut filter = [libc::sock_filter { code: 0, jt: 0, jf: 0, k: 0 }; seccomp::MOST];
        let len = seccomp::program(&mut filter);
        let program = libc::sock_fprog { len: len as u16, filter: filter.as_mut_ptr() };
        let set = libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const program);
        check(i64::from(set), status, 14);
        libc::execve(plan.python.as_ptr(), plan.argv.as_ptr(), plan.envp.as_ptr());
        fail(status, 15)
    }
}
