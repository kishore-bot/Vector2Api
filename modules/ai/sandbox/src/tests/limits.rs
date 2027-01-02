//! Time, memory, output, processes, what stays behind, and the refusal where
//! the isolation cannot be made.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{TRIED, holds, limits, run, run_as};
use crate::linux::{self, seccomp};
use crate::outcome::Limits;

#[test]
fn it_cannot_start_a_process_or_a_thread() {
    holds(&format!(
        "{TRIED}
import subprocess, threading, _posixsubprocess
for _ in range(100):
    assert refused(os.fork)
assert refused(os.forkpty)
assert refused(lambda: os.posix_spawn('/usr/bin/true', ['true'], {{}}))
assert refused(lambda: subprocess.run(['/usr/bin/true']))
assert refused(lambda: threading.Thread(target=print).start())
print('ok')"
    ));
}

#[test]
fn memory_is_limited_also_outside_the_address_space() {
    holds(&format!(
        "{TRIED}
import ctypes
assert refused(lambda: bytearray(512 << 20))
assert refused(lambda: os.memfd_create('x'))
libc = ctypes.CDLL(None)
assert libc.shmget(0, 1 << 30, 0o1600) == -1 and libc.msgget(0, 0o1600) == -1
def fill():
    for n in range(8):
        open(f'f{{n}}', 'wb').write(b'x' * (15 << 20))
assert refused(fill)
assert refused(lambda: open('big', 'wb').write(b'x' * (20 << 20)))
print('ok')"
    ));
}

fn short() -> Limits {
    Limits { seconds: 1, ..limits() }
}

/// The processes of the host whose command line holds `token`.
fn running(token: &str) -> usize {
    let entries = std::fs::read_dir("/proc").expect("/proc");
    // The code of a run is the file in memory that its process has as input.
    let code = entries.flatten().filter_map(|one| {
        let input = one.path().join("fd/0");
        let memory = std::fs::read_link(&input).ok()?.to_string_lossy().starts_with("/memfd:v2-code");
        memory.then(|| std::fs::read(input).ok())?
    });
    code.filter(|code| code.windows(token.len()).any(|part| part == token.as_bytes())).count()
}

#[test]
fn code_that_runs_too_long_is_killed() {
    for code in ["while True:\n    pass", "import os, time\nos.setsid()\ntime.sleep(60)",
                 "import signal, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\ntime.sleep(60)"] {
        let started = Instant::now();
        let done = run_as(&format!("# v2-long-run\n{code}"), &short(), Path::new("")).expect("isolated");
        assert!(done.timed_out && done.code == -9, "{done:?}");
        // The code would run for 60 seconds. A full computer may need long to start it.
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
    }
    assert_eq!(running("v2-long-run"), 0);
}

/// Run by the test below in a process of its own, which is then killed.
#[test]
fn a_server_to_be_killed() {
    if std::env::var_os("V2_SANDBOX_SERVER").is_some() {
        let code = "# v2-of-a-killed-server\nimport time\ntime.sleep(60)";
        let _ = linux::run(None, Path::new(""), code, &limits(), &AtomicBool::new(false));
    }
}

fn wait_for(seen: impl Fn() -> bool, what: &str) {
    let started = Instant::now();
    while !seen() {
        assert!(started.elapsed() < Duration::from_secs(8), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Also when the server dies while the process is still shutting itself in: each round
/// kills it at the first sight of the code, before python starts, or a little later.
#[test]
fn a_killed_server_leaves_no_process() {
    let mark = "v2-of-a-killed-server";
    for round in 0..20 {
        let mut server = std::process::Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", "tests::limits::a_server_to_be_killed"])
            .env("V2_SANDBOX_SERVER", "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("started");
        let began = Instant::now();
        while running(mark) == 0 {
            assert!(began.elapsed() < Duration::from_secs(8), "the code never ran");
        }
        std::thread::sleep(Duration::from_millis(round % 4 * 15));
        server.kill().expect("killed");
        server.wait().expect("gone");
        wait_for(|| running(mark) == 0, "the code outlived its server");
    }
}

#[test]
fn a_caller_that_stops_waiting_leaves_no_process() {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let thread = std::thread::spawn(move || {
        let code = "# v2-left-behind\nimport time\ntime.sleep(60)";
        linux::run(None, Path::new(""), code, &limits(), &flag)
    });
    let started = Instant::now();
    while running("v2-left-behind") == 0 {
        assert!(started.elapsed() < Duration::from_secs(8), "the process never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    cancel.store(true, Ordering::Release);
    assert!(thread.join().expect("the thread").is_err());
    assert_eq!(running("v2-left-behind"), 0);
}

#[test]
fn much_output_is_cut_and_ends_the_process() {
    let small = Limits { output: 1000, ..limits() };
    for stream in ["stdout", "stderr"] {
        let code = format!("import sys, time\nsys.{stream}.write('x' * 1000000)\nsys.{stream}.flush()\ntime.sleep(60)");
        let started = Instant::now();
        let done = run_as(&code, &small, Path::new("")).expect("isolated");
        assert!(done.truncated && !done.timed_out, "{}", done.code);
        assert_eq!(done.stdout.len().max(done.stderr.len()), 1000);
        assert!(started.elapsed() < Duration::from_secs(8));
    }
    // Exactly the limit is not cut.
    let done = run_as("import sys\nsys.stdout.write('x' * 1000)", &small, Path::new("")).expect("isolated");
    assert!(!done.truncated && done.stdout.len() == 1000);
}

#[test]
fn without_namespaces_nothing_runs() {
    // A filter on this thread alone makes the kernel refuse, as a container does.
    let refusal = std::thread::spawn(|| {
        let mut filter = [libc::sock_filter { code: 0, jt: 0, jf: 0, k: 0 }; seccomp::MOST];
        let len = seccomp::program(&mut filter);
        // The file of the code can be made here, so that the clone is what is refused.
        for one in filter.iter_mut().filter(|one| one.k == libc::SYS_memfd_create as u32) {
            one.k = u32::MAX;
        }
        let program = libc::sock_fprog { len: len as u16, filter: filter.as_mut_ptr() };
        // SAFETY: both calls change only this thread; the program lives for the call.
        unsafe {
            assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
            let set = libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const program);
            assert_eq!(set, 0);
        }
        linux::run(None, Path::new(""), "print('ran')", &limits(), &AtomicBool::new(false))
    })
    .join()
    .expect("the thread");
    let error = refusal.expect_err("refused");
    assert_eq!(error.code(), "E_UNAVAILABLE");
    assert!(error.message().contains("new namespaces were refused"), "{}", error.message());
}

#[test]
fn an_interpreter_that_cannot_start_is_a_refusal() {
    for python in ["/nowhere/bin/python3", "/usr/bin"] {
        let done = linux::run(
            Some(Path::new(python)), Path::new(""), "print(1)", &limits(), &AtomicBool::new(false),
        );
        assert_eq!(done.expect_err("refused").code(), "E_UNAVAILABLE", "{python}");
    }
    assert_eq!(run("print(1)").code, 0);
}
