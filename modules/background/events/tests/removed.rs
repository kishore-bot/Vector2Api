//! Deliveries that nothing takes any more, on SQLite in a file.
//! Build the libraries first (`cargo build -p v2-events -p v2-sqlite`).

mod common;

use tempfile::TempDir;
use v2_loader::{Section, Value as Setting};

use common::{open, reopen, sql};

#[test]
fn what_waits_for_a_taken_out_receiver_no_longer_counts() {
    let data = TempDir::new().expect("temp");
    let app = open(data.path());
    app.publish("", 1);
    app.publish("", 2);
    app.take_all(2);
    drop(app);

    // The broker is taken out of `forward`; the app has no listener either.
    let mut events = Section::empty();
    events.set("poll", Setting::Text("50ms".into()));
    events.set("max_waiting", Setting::Int(2));
    let app = reopen(data.path(), events);
    assert_eq!(app.try_publish("acme", "", 3), Ok(()));
    // Nothing is deleted: the broker finds them when it is back.
    assert_eq!(sql(data.path(), "SELECT count(*) FROM v2_event_deliveries"), "2");
}
