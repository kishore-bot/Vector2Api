//! A program whose reader is gone ends quietly, with its own exit code.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

#[path = "../src/quiet.rs"]
#[macro_use]
mod quiet;

const CHILD: &str = "V2_CLOSED_PIPE_CHILD";

/// The child: waits until the parent closed both pipes, then prints and ends with 7.
fn child() -> ! {
    let _ = std::io::stdin().read(&mut [0]);
    for row in 0..3 {
        println!("row {row}");
        print!("row {row} ");
        eprintln!("row {row}");
        eprint!("row {row} ");
    }
    println!();
    std::process::exit(7);
}

#[test]
fn printing_to_a_closed_pipe_keeps_the_exit_code() {
    if std::env::var_os(CHILD).is_some() {
        child();
    }
    let mut running = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", "printing_to_a_closed_pipe_keeps_the_exit_code", "--nocapture"])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the child starts");
    // The header of the test harness is written before the test runs.
    let mut out = running.stdout.take().expect("stdout");
    let mut seen = Vec::new();
    let mut byte = [0];
    while !seen.ends_with(b"running 1 test\n") {
        assert_eq!(out.read(&mut byte).expect("the header"), 1);
        seen.push(byte[0]);
    }
    drop(out);
    drop(running.stderr.take());
    running.stdin.take().expect("stdin").write_all(b"x").expect("go");
    assert_eq!(running.wait().expect("the child ends").code(), Some(7));
}
