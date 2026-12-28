//! The keyed ends on a real PostgreSQL, two apps at once. Ignored unless
//! `VECTOR_TEST_PG` is set, for example:
//! `VECTOR_TEST_PG="host=127.0.0.1 port=5432 name=vtest user=vtest password=..."`
//! Build the libraries first (`cargo build -p v2-events -p v2-postgres`).

// The helpers for SQLite are not used here.
#![allow(dead_code)]

mod common;

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use v2_loader::{Section, Value as Setting};

use common::{App, Taken, open_on};

fn entry() -> Section {
    let text = std::env::var("VECTOR_TEST_PG").expect("VECTOR_TEST_PG");
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("postgres".into()));
    for (key, value) in text.split_whitespace().filter_map(|part| part.split_once('=')) {
        let value = match key {
            "port" => Setting::Int(value.parse().expect("a port")),
            _ => Setting::Text(value.into()),
        };
        entry.set(key, value);
    }
    entry
}

/// Ends all at one time.
fn done_together(app: &App, all: &[Taken]) -> Vec<Result<bool, String>> {
    std::thread::scope(|scope| {
        let ends: Vec<_> = all.iter().map(|one| scope.spawn(move || app.done(one))).collect();
        ends.into_iter().map(|end| end.join().expect("ran")).collect()
    })
}

#[test]
#[ignore = "needs VECTOR_TEST_PG"]
fn two_apps_keep_the_order_of_every_key_and_a_lost_token_disturbs_no_other() {
    let data = TempDir::new().expect("temp");
    let apps = [open_on(data.path(), "postgres", entry(), false), open_on(data.path(), "postgres", entry(), true)];
    for number in 0..200 {
        apps[0].publish(&format!("k{}", number % 40), number);
    }
    // One of the first round ends with a wrong token: it waits for its lease, so
    // its key stops. The other 39 keys have five deliveries each.
    let mut first = apps[0].take_all(40);
    let stopped = first[0].number % 40;
    let seen = Mutex::new(first.iter().map(|one| (one.key.clone(), one.number)).collect::<Vec<_>>());
    first[0].token = "of another worker".into();
    for (at, end) in done_together(&apps[1], &first).into_iter().enumerate() {
        assert_eq!(end, Ok(at != 0));
    }
    std::thread::scope(|scope| {
        for app in &apps {
            scope.spawn(|| {
                let until = Instant::now() + Duration::from_secs(60);
                while seen.lock().expect("lock").len() < 196 {
                    assert!(Instant::now() < until, "not all came");
                    let taken = app.take();
                    seen.lock().expect("lock").extend(taken.iter().map(|one| (one.key.clone(), one.number)));
                    for (one, mut end) in taken.iter().zip(done_together(app, &taken)) {
                        while let Err(code) = end {
                            assert_eq!(code, "E_UNAVAILABLE");
                            end = app.done(one);
                        }
                        assert_eq!(end, Ok(true));
                    }
                }
            });
        }
    });
    let mut last = HashMap::new();
    for (key, number) in seen.into_inner().expect("lock") {
        assert!(number % 40 != stopped || number < 40, "the key of a delivery that runs stays with it");
        if let Some(before) = last.insert(key.clone(), number) {
            assert!(before < number, "{key}: {number} after {before}");
        }
    }
    assert_eq!(last.len(), 40);
}
