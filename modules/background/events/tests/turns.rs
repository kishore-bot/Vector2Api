//! The fair turn of the tenants, on SQLite in a file.
//! Build the libraries first (`cargo build -p v2-events -p v2-sqlite`).

mod common;

use tempfile::TempDir;

use common::{open, sql};

#[test]
fn dead_deliveries_do_not_put_their_tenant_behind_the_others() {
    let data = TempDir::new().expect("temp");
    let app = open(data.path());
    for number in 0..5 {
        app.publish("", number);
    }
    for one in app.take_all(5) {
        app.die(&one);
    }
    for number in 10..13 {
        app.publish_as("beta", "", number);
    }
    app.publish("", 20);
    let ready = app.take_all(4);
    let turn = |number: i64| sql(data.path(), &format!("SELECT turn FROM v2_event_deliveries WHERE data = '{number}'"));
    assert_eq!(ready.len(), 4);
    // The dead ones are kept, and the new one of their tenant starts at the head.
    assert_eq!(turn(20), turn(10));
}
