//! Two services of a split app on one database: each keeps its own events.
//! Build the libraries first (`cargo build -p v2-events -p v2-sqlite`).

#![allow(dead_code)]

mod common;

use std::time::Duration;

use tempfile::TempDir;

use common::{open, service, sql, unmade};
use v2_loader::{Section, Value as Setting};

#[test]
fn an_event_leaves_only_through_the_service_that_sent_it() {
    let data = TempDir::new().expect("temp");
    let orders = service(data.path(), "orders");
    let billing = service(data.path(), "billing");
    // Many, and the other service looks all the time, so it would get some.
    for number in 0..40 {
        billing.publish("", number);
        assert!(orders.take().is_empty(), "the event of another service");
    }
    let mut numbers: Vec<i64> = billing.take_all(40).iter().map(|one| one.number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, (0..40).collect::<Vec<_>>());
    std::thread::sleep(Duration::from_millis(200));
    assert!(orders.take().is_empty());
    assert_eq!(sql(data.path(), "SELECT count(*) FROM v2_event_deliveries"), "40");
}

#[test]
fn what_was_sent_before_the_app_was_split_still_goes_out() {
    let data = TempDir::new().expect("temp");
    let whole = open(data.path());
    whole.publish("", 1);
    drop(whole.take_all(1).iter().map(|one| whole.done(one).expect("ended")).collect::<Vec<_>>());
    drop(whole);
    sql(
        data.path(),
        "INSERT INTO v2_events SELECT '018f0000-0000-7000-8000-000000000000', name, tenant, event_key, '2', depth, \
         made, 0, NULL FROM v2_events|SELECT 1",
    );
    let orders = service(data.path(), "orders");
    assert_eq!(orders.take_all(1)[0].number, 2);
}

#[test]
fn a_table_without_the_new_column_stops_the_start_with_what_to_run() {
    let data = TempDir::new().expect("temp");
    drop(open(data.path()));
    sql(data.path(), "ALTER TABLE v2_events DROP COLUMN service|SELECT 1");
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("events.db".into()));
    let app = unmade(data.path(), "sqlite", entry);
    let error = app.call("events.ready/1", &[]).map(drop).expect_err("no column");
    assert!(error.message.contains("run `vector2 migrate`"), "{}", error.message);
}
