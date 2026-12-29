//! The schema steps of modules (`db.fixed/1`) in a migration, with a fake
//! database (not run yet).

mod common;

use common::db::{App, Db};
use v2_db::fixed::DdlStep;
use v2_db::model::Catalog;
use v2_migrate::{Error, Options, desired};
use v2_sql::Postgres;

const SQL: &str = "ALTER TABLE orders ADD COLUMN embedding vector(3)";
const ADDED: &str = "orders\tcolumns\tembedding";

fn catalog() -> Catalog {
    Catalog { models: vec![common::orders()] }
}

/// A database that has the models, and where the step adds a column to one.
fn current() -> (App, Db) {
    let app = App::new();
    let full = desired(&catalog(), &Postgres).expect("valid");
    let first = app.revision(&[], &full);
    let mut after = full.clone();
    after.get_mut("orders").expect("table").columns.insert("embedding".into(), "vector(3)".into());
    let db = Db {
        history: vec![("1".into(), first.checksum.clone())],
        schema: full,
        changes: vec![("ADD COLUMN embedding".into(), after)],
        ..Db::default()
    };
    (app, db)
}

fn with(sql: &str) -> Options {
    Options { module_steps: vec![DdlStep::new("rag", "embedding", sql)], ..Options::default() }
}

fn run(app: &App, db: &mut Db, words: &[&str], options: &Options) -> Result<(i64, String), Error> {
    app.run(db, &catalog(), words, "release", options)
}

#[test]
fn a_step_is_shown_approved_applied_recorded_and_no_drift_afterwards() {
    let (app, mut db) = current();
    let options = with(SQL);
    let (code, text) = run(&app, &mut db, &["migrate"], &options).expect("asks");
    assert_eq!((code, db.ran("ADD COLUMN")), (3, 0), "{text}");
    assert!(text.contains("module step rag/embedding") && text.contains(SQL), "{text}");
    let token = text.split("--approve ").nth(1).and_then(|rest| rest.split_whitespace().next()).expect("a token");

    let (code, text) = run(&app, &mut db, &["migrate", "--approve", token], &options).expect("applied");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Applied module step rag/embedding"), "{text}");
    assert_eq!(db.steps, [["rag".into(), "embedding".into(), options.module_steps[0].digest.clone(), ADDED.into()]]);

    let (code, text) = run(&app, &mut db, &["migrate"], &options).expect("no drift");
    assert_eq!((code, db.ran("ADD COLUMN")), (0, 1), "{text}");
    assert!(text.contains("No pending changes"), "{text}");
    // Also without the module: what the step added stays left out.
    let (code, text) = run(&app, &mut db, &["migrate"], &Options::default()).expect("no drift");
    assert_eq!(code, 0, "{text}");
}

#[test]
fn an_applied_step_with_another_text_is_refused_by_name() {
    let (app, mut db) = current();
    db.steps.push(["rag".into(), "embedding".into(), "another".into(), String::new()]);
    let error = run(&app, &mut db, &["migrate"], &with(SQL)).expect_err("refused").to_string();
    assert!(error.contains("\"embedding\"") && error.contains("rag") && error.contains("new name"), "{error}");
}

#[test]
fn a_step_may_only_add_to_a_table_of_the_models() {
    let (app, mut db) = current();
    let mut after = db.schema.clone();
    after.get_mut("orders").expect("table").columns.remove("code");
    db.changes = vec![("DROP COLUMN".into(), after)];
    let options = Options { steps_without_yes: true, ..with("ALTER TABLE orders DROP COLUMN code") };
    let error = run(&app, &mut db, &["migrate"], &options).expect_err("refused").to_string();
    assert!(error.contains("may only add"), "{error}");
    assert!(db.steps.is_empty());
}

#[test]
fn a_start_is_behind_while_a_step_is_not_applied() {
    let (app, mut db) = current();
    let (code, text) = run(&app, &mut db, &["start"], &with(SQL)).expect("looks");
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("module step rag/embedding"), "{text}");
}
