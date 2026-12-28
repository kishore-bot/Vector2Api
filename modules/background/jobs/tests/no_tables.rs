//! `vector2 jobs list` on a database without the tables says what to run.
//! Build the libraries first (`cargo build -p v2-jobs -p v2-sqlite`).

mod common;

use common::{Options, text, unmade};
use v2_abi::Cell;

#[test]
fn a_list_without_tables_says_to_migrate() {
    let folder = tempfile::tempdir().expect("temp");
    let app = unmade(folder.path(), Options { jobs: Vec::new(), lease: 60, workers: 0 });
    let data = folder.path().display().to_string();
    for word in ["list", "dead", "sagas"] {
        let words = [text(word)];
        let args = [text(""), text(&data), Cell::list(&words).expect("short"), text("dev")];
        let error = app.call("jobs.command/1", &args).map(drop).expect_err("no tables");
        assert!(error.message.contains("run `vector2 migrate`"), "{word}: {}", error.message);
    }
}
