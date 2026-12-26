//! The guard: a small process between the server and each program it starts.
//! Its standard input is the life line. First comes what the program reads
//! (`LENGTH\n` and that many bytes); after that the guard waits. When the pipe
//! ends, because the server dropped it, crashed or was killed, the guard ends
//! the program and everything the program started.

use std::io::{self, BufRead, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How long a program may take to stop by itself before it is killed.
const GRACE: Duration = Duration::from_secs(6);
const TICK: Duration = Duration::from_millis(20);
pub const MAX_INPUT: usize = 4 << 20;

pub fn run(args: &[String]) -> i32 {
    let Some((program, rest)) = args
        .strip_prefix(&["--".to_string()])
        .and_then(<[String]>::split_first)
    else {
        eprintln!("error: guard needs -- PROGRAM");
        return 2;
    };
    let mut input = io::stdin().lock();
    let data = match read_input(&mut input) {
        Ok(data) => data,
        Err(error) => {
            eprintln!("error: guard got no input: {error}");
            return 2;
        }
    };
    drop(input);
    let mut command = Command::new(program);
    command.args(rest).stdin(Stdio::piped());
    own_group(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("error: cannot start {program}: {error}");
            return crate::run::tool::NOT_STARTED;
        }
    };
    if let Some(mut pipe) = child.stdin.take() {
        // On a thread: a program that does not read must not stop the watch.
        thread::spawn(move || pipe.write_all(&data));
    }
    watch(&mut child)
}

/// `LENGTH\n` and then the bytes.
pub fn read_input(from: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a length");
    let mut line = String::new();
    from.by_ref().take(32).read_line(&mut line)?;
    let length: usize = line.trim_end().parse().map_err(|_| bad())?;
    if length > MAX_INPUT {
        return Err(bad());
    }
    let mut data = vec![0; length];
    from.read_exact(&mut data)?;
    Ok(data)
}

fn watch(child: &mut Child) -> i32 {
    let (gone, parent_gone) = mpsc::channel();
    thread::spawn(move || {
        let mut rest = [0u8; 256];
        let mut input = io::stdin();
        while matches!(input.read(&mut rest), Ok(1..)) {}
        let _ = gone.send(());
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code().unwrap_or(1),
            Ok(None) => {}
            Err(_) => return 1,
        }
        if parent_gone.recv_timeout(TICK).is_ok() {
            end(child);
            return 130;
        }
    }
}

#[cfg(unix)]
pub fn own_group(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

#[cfg(not(unix))]
pub fn own_group(_command: &mut Command) {}

/// Stops the program and its children: first asked, then killed.
fn end(child: &mut Child) {
    if cfg!(windows) {
        // A launcher such as `vector2.exe` has Python under it: end the tree.
        quiet("taskkill", &["/T", "/F", "/PID", &child.id().to_string()]);
    } else {
        let group = format!("-{}", child.id());
        quiet("kill", &["-s", "TERM", "--", &group]);
        let until = Instant::now() + GRACE;
        while Instant::now() < until && matches!(child.try_wait(), Ok(None)) {
            thread::sleep(TICK);
        }
        // Also when the leader has ended: others of the group may be left.
        quiet("kill", &["-s", "KILL", "--", &group]);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn quiet(program: &str, args: &[&str]) {
    let _ = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::read_input;

    #[test]
    fn input_is_a_length_and_that_many_bytes() {
        let mut from = &b"3\nabcrest"[..];
        assert_eq!(read_input(&mut from).expect("input"), b"abc");
        assert_eq!(from, b"rest");
    }

    #[test]
    fn a_wrong_length_is_refused() {
        for bad in ["", "x\n", "9\nab", "99999999999\n"] {
            assert!(read_input(&mut bad.as_bytes()).is_err(), "{bad:?}");
        }
    }
}
