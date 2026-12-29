//! The guard ends what it started when its life line ends.

#![cfg(unix)]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn guard(script: &str) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_vector2-studio"))
        .args(["guard", "--", "sh", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("guard starts")
}

#[test]
fn the_program_reads_its_input() {
    let mut child = guard("cat");
    child
        .stdin
        .as_mut()
        .expect("pipe")
        .write_all(b"5\nhello")
        .expect("write");
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("pipe")
        .read_to_string(&mut out)
        .expect("read");
    assert_eq!(out, "hello");
    assert!(child.wait().expect("end").success());
}

#[test]
fn a_closed_life_line_ends_the_program_and_what_it_started() {
    let mut child = guard("sleep 60 & sleep 60");
    child
        .stdin
        .as_mut()
        .expect("pipe")
        .write_all(b"0\n")
        .expect("write");
    std::thread::sleep(Duration::from_millis(200));
    let began = Instant::now();
    drop(child.stdin.take());
    // The output ends only when every process that holds it has ended.
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("pipe")
        .read_to_string(&mut out)
        .expect("read");
    child.wait().expect("end");
    assert!(began.elapsed() < Duration::from_secs(20));
}
