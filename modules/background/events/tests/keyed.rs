//! The ends of keyed deliveries on SQLite in a file, many at once.
//! Build the libraries first (`cargo build -p v2-events -p v2-sqlite`).

mod common;

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use common::{Taken, open, sql};

fn numbers(taken: &[Taken]) -> Vec<i64> {
    let mut all: Vec<i64> = taken.iter().map(|one| one.number).collect();
    all.sort_unstable();
    all
}

#[test]
fn many_ends_use_one_transaction_and_free_the_next_of_each_key() {
    let data = TempDir::new().expect("temp");
    let app = open(data.path());
    for number in 0..80 {
        app.publish(&format!("k{}", number % 40), number);
    }
    let first = app.take_all(40);
    assert_eq!(numbers(&first), (0..40).collect::<Vec<_>>());
    assert!(app.take().is_empty(), "one of a key at a time");
    // Every lock of the counter row writes one line.
    sql(data.path(), "CREATE TABLE locks (one INTEGER)");
    sql(data.path(), "CREATE TRIGGER counted AFTER UPDATE ON v2_event_counter BEGIN INSERT INTO locks VALUES (1); END");
    let ends = app.done_together(data.path(), &first);
    assert!(ends.iter().all(|end| *end == Ok(true)), "{ends:?}");
    let locks: i64 = sql(data.path(), "SELECT count(*) FROM locks").parse().expect("a number");
    assert!((1..=4).contains(&locks), "{locks} transactions for 40 ends");
    assert_eq!(numbers(&app.take_all(40)), (40..80).collect::<Vec<_>>());
}

#[test]
fn a_lost_token_in_a_block_disturbs_no_other() {
    let data = TempDir::new().expect("temp");
    let app = open(data.path());
    for number in 0..20 {
        app.publish(&format!("k{}", number % 10), number);
    }
    let mut first = app.take_all(10);
    let lost = first.iter().position(|one| one.number == 3).expect("taken");
    first[lost].token = "of another worker".into();
    for (one, end) in first.iter().zip(app.done_together(data.path(), &first)) {
        assert_eq!(end, Ok(one.number != 3), "{one:?}");
    }
    // The key of the lost one stays with it: 13 is not free.
    let next = app.take_all(9);
    assert_eq!(numbers(&next), [10, 11, 12, 14, 15, 16, 17, 18, 19]);
}

#[test]
fn an_sql_error_in_a_block_stops_only_its_own_row() {
    let data = TempDir::new().expect("temp");
    let app = open(data.path());
    for number in 0..20 {
        app.publish(&format!("k{}", number % 10), number);
    }
    let first = app.take_all(10);
    let trigger = "CREATE TRIGGER bad BEFORE DELETE ON v2_event_deliveries WHEN old.data = '3' \
                   BEGIN SELECT RAISE(ABORT, 'a bad row'); END";
    sql(data.path(), trigger);
    for (one, end) in first.iter().zip(app.done_together(data.path(), &first)) {
        assert_eq!(end.is_ok(), one.number != 3, "{one:?} {end:?}");
    }
    assert_eq!(numbers(&app.take_all(9)), [10, 11, 12, 14, 15, 16, 17, 18, 19]);
    // When the fault is gone, the same end goes through.
    sql(data.path(), "DROP TRIGGER bad");
    let bad = first.iter().find(|one| one.number == 3).expect("taken");
    assert_eq!(app.done(bad), Ok(true));
    assert_eq!(numbers(&app.take_all(1)), [13]);
}

const SECOND: &str = "V2_EVENTS_SECOND";

/// Publishes its half, then takes and ends until none is left. Each delivery is
/// written down before its end: the next of its key cannot come earlier.
fn work(data: &Path, half: i64) {
    let app = open(data);
    for number in (half..60).step_by(2) {
        app.publish(&format!("k{}", number % 6), number);
    }
    let mut seen = File::options().append(true).create(true).open(data.join("seen")).expect("opens");
    let until = Instant::now() + Duration::from_secs(30);
    while fs::read_to_string(data.join("seen")).expect("read").lines().count() < 60 {
        assert!(Instant::now() < until, "not all came");
        for one in app.take() {
            seen.write_all(format!("{} {}\n", one.key, one.number).as_bytes()).expect("written");
            while let Err(code) = app.done(&one) {
                assert_eq!(code, "E_UNAVAILABLE");
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The other process of the next test. It does nothing on its own.
#[test]
fn the_second_process() {
    if let Some(data) = std::env::var_os(SECOND) {
        work(Path::new(&data), 1);
    }
}

#[test]
fn two_processes_keep_the_order_of_every_key() {
    let data = TempDir::new().expect("temp");
    // The tables are there before the second process looks for them.
    drop(open(data.path()));
    let mut second = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", "the_second_process"])
        .env(SECOND, data.path())
        .spawn()
        .expect("starts");
    work(data.path(), 0);
    assert!(second.wait().expect("ran").success());
    let seen = fs::read_to_string(data.path().join("seen")).expect("read");
    let mut last: HashMap<&str, i64> = HashMap::new();
    for (key, number) in seen.lines().map(|line| line.split_once(' ').expect("two words")) {
        let number: i64 = number.parse().expect("a number");
        if let Some(before) = last.insert(key, number) {
            // Each process stores its own half in order.
            assert!(before % 2 != number % 2 || before < number, "{key}: {number} after {before}");
        }
    }
    assert_eq!((last.len(), seen.lines().count()), (6, 60));
}
