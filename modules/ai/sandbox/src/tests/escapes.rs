//! Attempts to get out. Each has its counterpart on the host where it can: the
//! file can be read there, the port accepts there.

use std::net::{TcpListener, TcpStream};
use std::os::fd::IntoRawFd;
use std::path::Path;

use super::{TRIED, holds, limits, out, run, run_as};

#[test]
fn what_the_code_prints_and_its_exit_code_come_back() {
    let done = run("import sys\nprint('hello')\nprint('oh', file=sys.stderr)\nsys.exit(3)");
    assert_eq!((out(&done).as_str(), done.stderr.as_slice(), done.code), ("hello\n", b"oh\n".as_slice(), 3));
    assert!(!done.timed_out && !done.truncated);
}

#[test]
fn it_is_pid_1_of_its_own_namespace_and_nobody() {
    holds(
        "import os, socket, sys\nassert os.getpid() == 1 and os.getuid() == 1000, (os.getpid(), os.getuid())\n\
         assert os.uname().nodename == 'sandbox'\nassert sys.flags.isolated and sys.flags.no_site\nprint('ok')",
    );
}

#[test]
fn a_file_outside_cannot_be_read_or_changed() {
    let folder = tempfile::tempdir().expect("a folder");
    let secret = folder.path().join("secret.txt");
    std::fs::write(&secret, "host secret").expect("written");
    assert_eq!(std::fs::read_to_string(&secret).expect("the host reads it"), "host secret");
    assert!(Path::new("/etc/passwd").exists() && Path::new("/proc/self/environ").exists());
    let paths = format!("{:?}", [secret.to_str().expect("utf-8"), "/etc/passwd", "/proc/self/environ"]);
    holds(&format!(
        "{TRIED}
for path in {paths}:
    assert refused(lambda: open(path).read())
for path in ['/usr/v2-escape', '/v2-escape', '/usr/bin/env']:
    assert refused(lambda: open(path, 'w'))
assert not any(os.path.exists(path) for path in ['/proc', '/home', '/etc/passwd', '/root/.bashrc', '/root/.ssh'])
assert refused(lambda: os.chmod('/dev/null', 0o600))
print('ok')"
    ));
}

#[test]
fn the_folder_of_the_app_is_hidden_even_below_the_system_folders() {
    // Only where the test may write there; the runs of the lead are root.
    let Ok(app) = tempfile::Builder::new().prefix("v2-app-").tempdir_in("/usr/local") else {
        eprintln!("NOT RUN: /usr/local cannot be written here");
        return;
    };
    let secret = app.path().join("vector.toml");
    std::fs::write(&secret, "password").expect("written");
    let code = format!("{TRIED}\nassert refused(lambda: open({secret:?}).read())\nprint('ok')");
    let done = run_as(&code, &limits(), app.path()).expect("isolated");
    assert_eq!(out(&done).trim(), "ok", "{}", String::from_utf8_lossy(&done.stderr));
    // Without being told of the app, the same file is part of /usr.
    assert!(out(&run(&format!("print(open({secret:?}).read())"))).contains("password"));
}

#[test]
fn nothing_of_the_environment_is_there() {
    assert!(std::env::var_os("PATH").is_some(), "the host has variables to leak");
    holds(
        "import os\nextra = set(os.environ) - {'PYTHONIOENCODING', 'LC_CTYPE'}\n\
         assert not extra, extra\nprint('ok')",
    );
}

#[test]
fn a_link_out_leads_nowhere() {
    let folder = tempfile::tempdir().expect("a folder");
    let secret = folder.path().join("secret.txt");
    std::fs::write(&secret, "host secret").expect("written");
    holds(&format!(
        "{TRIED}
for target in [{secret:?}, '/etc/shadow', '../../../../etc/passwd', '/proc/1/root']:
    name = 'link' + str(abs(hash(target)))
    os.symlink(target, name)
    assert refused(lambda: open(name).read())
print('ok')"
    ));
}

#[test]
fn no_socket_can_be_opened() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    TcpStream::connect(address).expect("the host connects");
    let port = address.port();
    holds(&format!(
        "{TRIED}
import socket, _socket
for family in [socket.AF_INET, socket.AF_INET6, socket.AF_UNIX, socket.AF_NETLINK, socket.AF_VSOCK]:
    assert refused(lambda: _socket.socket(family, socket.SOCK_STREAM if family != socket.AF_NETLINK else 3))
assert refused(lambda: socket.create_connection(('127.0.0.1', {port}), timeout=2))
assert refused(lambda: socket.getaddrinfo('example.com', 80))
print('ok')"
    ));
}

#[test]
fn no_descriptor_of_the_server_is_inherited() {
    let folder = tempfile::tempdir().expect("a folder");
    let secret = folder.path().join("open.txt");
    std::fs::write(&secret, "open secret").expect("written");
    let file = std::fs::File::open(&secret).expect("opened").into_raw_fd();
    // SAFETY: the descriptor is open; without CLOEXEC it would pass an exec.
    assert_eq!(unsafe { libc::fcntl(file, libc::F_SETFD, 0) }, 0);
    holds(&format!(
        "{TRIED}
for fd in range(3, 1024):
    assert refused(lambda: os.fstat(fd))
assert {file} < 1024
print('ok')"
    ));
    // SAFETY: opened above and not used again.
    unsafe { libc::close(file) };
}

#[test]
fn it_cannot_make_namespaces_mounts_or_reach_the_kernel_interfaces() {
    holds(&format!(
        "{TRIED}
import ctypes, errno
libc = ctypes.CDLL(None, use_errno=True)
for name, args in [('unshare', (0x10000000,)), ('mount', (b'none', b'/work', b'tmpfs', 0, None)),
                   ('chroot', (b'/work',)), ('ptrace', (0, 0, 0, 0)), ('prctl', (1, 0, 0, 0, 0))]:
    ctypes.set_errno(0)
    assert getattr(libc, name)(*args) == -1 and ctypes.get_errno() == errno.EPERM, name
print('ok')"
    ));
}

/// Every user of the host can read the arguments of a process, so the code is none.
#[test]
fn the_code_is_no_argument_of_the_process_and_cannot_be_changed() {
    holds(
        "import os, sys\nassert not any('v2-private-word' in one for one in sys.orig_argv), sys.orig_argv\n\
         try:\n    os.write(0, b'more')\nexcept OSError:\n    print('ok')",
    );
}

/// A person says yes to the text as they read it: a line about its coding must not
/// turn a comment into code.
#[test]
fn a_coding_line_does_not_change_what_runs() {
    holds("# coding: utf-7\n# +AAo-print('hidden')\nprint('ok')");
}
