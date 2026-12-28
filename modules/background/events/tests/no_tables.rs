//! `vector2 events list` on a database without the tables says what to run.
//! Build the libraries first (`cargo build -p v2-events -p v2-sqlite`).

#![allow(dead_code, unused_imports)]

mod common;

use common::unmade;
use v2_abi::Cell;
use v2_loader::{Section, Value as Setting};

#[test]
fn a_list_without_tables_says_to_migrate() {
    let folder = tempfile::tempdir().expect("temp");
    let mut entry = Section::empty();
    entry.set("kind", Setting::Text("sqlite".into()));
    entry.set("name", Setting::Text("events.db".into()));
    let app = unmade(folder.path(), "sqlite", entry);
    let data = folder.path().display().to_string();
    let text = |value| Cell::text(value).expect("short");
    for word in ["list", "dead"] {
        let words = [text(word)];
        let args = [text(""), text(&data), Cell::list(&words).expect("short"), text("dev")];
        let error = app.call("events.command/1", &args).map(drop).expect_err("no tables");
        assert!(error.message.contains("run `vector2 migrate`"), "{word}: {}", error.message);
    }
}
