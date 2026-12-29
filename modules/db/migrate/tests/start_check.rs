//! The look before `vector2 run`, in every case (not run yet).

mod common;

use common::db::{App, Db};
use v2_db::model::Catalog;
use v2_migrate::{Options, Revision, desired};
use v2_sql::Postgres;

fn catalog() -> Catalog {
    Catalog { models: vec![common::orders()] }
}

fn with_one_file() -> (App, Revision) {
    let app = App::new();
    let first = app.revision(&[], &desired(&catalog(), &Postgres).expect("valid"));
    (app, first)
}

fn applied(first: &Revision) -> Db {
    Db { history: vec![("1".into(), first.checksum.clone())], ..Db::default() }
}

#[test]
fn a_database_that_is_behind_is_refused_and_names_what_is_missing() {
    let (app, _) = with_one_file();
    let mut db = Db::default();
    let (code, text) = app.run(&mut db, &catalog(), &["start"], "release", &Options::default()).expect("answered");
    assert_eq!(code, 3);
    assert!(text.contains("0001_step") && text.contains("vector2 migrate --database db --flavor release"));
    assert_eq!(db.ran("CREATE"), 0, "nothing is changed");
    assert_eq!(db.ran("pg_try_advisory_lock"), 0, "a look takes no lock");
}

#[test]
fn the_same_history_starts_without_a_word() {
    let (app, first) = with_one_file();
    let mut db = applied(&first);
    let answer = app.run(&mut db, &catalog(), &["start"], "release", &Options::default()).expect("answered");
    assert_eq!(answer, (0, String::new()));
}

#[test]
fn a_database_that_is_ahead_starts_with_a_warning() {
    let (app, first) = with_one_file();
    let mut db = applied(&first);
    db.history.push(("2".into(), "newer".into()));
    let (code, text) = app.run(&mut db, &catalog(), &["start"], "uat", &Options::default()).expect("answered");
    assert_eq!(code, 4);
    assert!(text.starts_with("warning:"));
}

#[test]
fn a_changed_checksum_is_refused() {
    let (app, _) = with_one_file();
    let mut db = Db { history: vec![("1".into(), "other".into())], ..Db::default() };
    let error = app.run(&mut db, &catalog(), &["start"], "release", &Options::default()).expect_err("refused");
    assert!(error.to_string().contains("mismatch at version 1"));
}

#[test]
fn models_that_no_file_records_are_refused() {
    let app = App::new();
    let mut db = Db::default();
    let error = app.run(&mut db, &catalog(), &["start"], "release", &Options::default()).expect_err("refused");
    assert!(error.to_string().contains("vector2 db generate"));
}

#[test]
fn check_off_and_dev_look_at_nothing() {
    let (app, _) = with_one_file();
    let mut db = Db::default();
    let off = Options { check: false, ..Options::default() };
    let (code, text) = app.run(&mut db, &catalog(), &["start", "--migrate"], "release", &off).expect("answered");
    assert_eq!(code, 0);
    assert!(text.contains("not checked"));
    let dev = app.run(&mut db, &catalog(), &["start"], "dev", &Options::default()).expect("answered");
    assert_eq!(dev, (0, String::new()));
    assert!(db.seen.is_empty());
}

#[test]
fn migrate_at_start_applies_the_safe_steps() {
    let (app, first) = with_one_file();
    let mut db = Db {
        changes: vec![("CREATE TABLE public.\"orders\"".into(), first.body.schema.clone())],
        ..Db::default()
    };
    let at_start = Options { at_start: true, ..Options::default() };
    let (code, text) = app.run(&mut db, &catalog(), &["start"], "release", &at_start).expect("applied");
    assert_eq!((code, text.as_str()), (0, "applied 1 migration(s)"));
    assert_eq!(db.history.len(), 1);
    assert!(db.place("SET LOCAL lock_timeout = 5000") < db.place("CREATE TABLE public.\"orders\""));
}

#[test]
fn migrate_at_start_refuses_a_step_that_needs_a_person() {
    let (app, first) = with_one_file();
    let mut wider = first.body.schema.clone();
    wider.get_mut("orders").expect("table").columns.insert("old".into(), "text".into());
    let app2 = App::new();
    let one = app2.revision(&[], &wider);
    app2.revision(std::slice::from_ref(&one), &first.body.schema);
    let mut db = applied(&one);
    db.schema = wider;
    let (code, text) = app2.run(&mut db, &catalog(), &["start", "--migrate"], "release", &Options::default())
        .expect("answered");
    assert_eq!(code, 3);
    assert!(text.contains("DROP COLUMN") && text.contains("Two releases") && text.contains("take a backup first"));
    assert!(text.contains("--approve "));
    assert_eq!(db.ran("DROP COLUMN"), 0);
    drop(app);
}
