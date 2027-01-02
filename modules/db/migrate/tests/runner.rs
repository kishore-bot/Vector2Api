//! The waits and the index that is built on its own, with a fake database (not run yet).

mod common;

use std::time::Duration;

use common::db::{App, Db};
use v2_db::model::Catalog;
use v2_migrate::{Error, Options, Revision, desired};
use v2_sql::Postgres;

const INDEX: &str = "orders_tenant_status_idx";

fn catalog() -> Catalog {
    Catalog { models: vec![common::orders()] }
}

/// Two files: the second only adds an index to a table that exists.
fn two_files() -> (App, Revision, Revision) {
    let app = App::new();
    let full = desired(&catalog(), &Postgres).expect("valid");
    let mut bare = full.clone();
    bare.get_mut("orders").expect("table").indexes.remove(INDEX);
    let first = app.revision(&[], &bare);
    let second = app.revision(std::slice::from_ref(&first), &full);
    (app, first, second)
}

/// The database after the first file.
fn behind_one(first: &Revision, second: &Revision) -> Db {
    Db {
        history: vec![("1".into(), first.checksum.clone())],
        schema: first.body.schema.clone(),
        changes: vec![("CREATE INDEX CONCURRENTLY".into(), second.body.schema.clone())],
        ..Db::default()
    }
}

fn migrate(app: &App, db: &mut Db, options: &Options) -> Result<(i64, String), Error> {
    app.run(db, &catalog(), &["migrate"], "release", options)
}

#[test]
fn another_machine_is_waited_for() {
    let (app, first, second) = two_files();
    let mut db = behind_one(&first, &second);
    db.busy = 3;
    let (code, _) = migrate(&app, &mut db, &Options::default()).expect("applied");
    assert_eq!(code, 0);
    assert_eq!(db.pauses, [100, 200, 400].map(Duration::from_millis));
    assert_eq!(db.ran("pg_advisory_unlock"), 1);
}

#[test]
fn the_wait_has_an_end() {
    let (app, first, second) = two_files();
    let mut db = behind_one(&first, &second);
    db.busy = u32::MAX;
    let short = Options { wait: Duration::from_secs(2), ..Options::default() };
    assert_eq!(migrate(&app, &mut db, &short).expect_err("gave up"), Error::Busy);
    assert_eq!(db.pauses.iter().sum::<Duration>(), Duration::from_secs(2));
}

#[test]
fn an_index_on_a_table_that_exists_is_built_outside_the_transaction() {
    let (app, first, second) = two_files();
    let mut db = behind_one(&first, &second);
    migrate(&app, &mut db, &Options::default()).expect("applied");
    let recorded = db.place("INSERT INTO public.vector2_migrations");
    let noted = db.place("INSERT INTO public.vector2_open_indexes");
    let built = db.place("CREATE INDEX CONCURRENTLY");
    let commit = db.seen.iter().enumerate().position(|(at, sql)| at > noted && sql == "COMMIT").expect("commit");
    assert!(recorded < noted && noted < commit && commit < built);
    assert!(db.place("SET lock_timeout = 0") < built);
    assert!(db.open.is_empty());
}

#[test]
fn a_build_that_broke_is_dropped_and_made_again_by_the_next_run() {
    let (app, first, second) = two_files();
    let mut db = behind_one(&first, &second);
    db.faults.push(("CREATE INDEX CONCURRENTLY".into(), "Broken(\"disk\")".into(), 1));
    assert!(matches!(migrate(&app, &mut db, &Options::default()), Err(Error::Database(_))));
    assert_eq!(db.history.len(), 2, "the other steps are recorded");
    assert_eq!(db.open.len(), 1, "and the index is noted as open");
    let (code, text) = app.run(&mut db, &catalog(), &["start"], "release", &Options::default()).expect("look");
    assert_eq!(code, 3, "behind until it is built: {text}");

    db.built.insert(INDEX.into(), false);
    db.seen.clear();
    let (code, text) = migrate(&app, &mut db, &Options::default()).expect("finished");
    assert_eq!(code, 0);
    assert!(text.contains(&format!("Built index {INDEX}")), "{text}");
    assert!(!text.contains("Still to be built") && !text.contains("No pending changes"), "{text}");
    assert!(db.place("DROP INDEX CONCURRENTLY IF EXISTS") < db.place("CREATE INDEX CONCURRENTLY"));
    assert!(db.open.is_empty());
    assert_eq!(db.history.len(), 2);
}

#[test]
fn a_build_that_ended_before_it_was_noted_only_loses_its_row() {
    let (app, first, second) = two_files();
    let mut db = behind_one(&first, &second);
    db.history.push(("2".into(), second.checksum.clone()));
    db.open.push(["2".into(), "orders".into(), INDEX.into()]);
    db.schema = second.body.schema.clone();
    db.built.insert(INDEX.into(), true);
    migrate(&app, &mut db, &Options::default()).expect("finished");
    assert_eq!(db.ran("INDEX CONCURRENTLY"), 0);
    assert!(db.open.is_empty());
}

/// One file that adds a column to a table that exists.
fn added_column() -> (App, Db) {
    let app = App::new();
    let full = desired(&catalog(), &Postgres).expect("valid");
    let mut short = full.clone();
    short.get_mut("orders").expect("table").columns.insert("note".into(), "text".into());
    let first = app.revision(&[], &short);
    let mut wider = short.clone();
    wider.get_mut("orders").expect("table").columns.insert("extra".into(), "text".into());
    app.revision(std::slice::from_ref(&first), &wider);
    let db = Db {
        history: vec![("1".into(), first.checksum.clone())],
        schema: short,
        changes: vec![("ADD COLUMN \"extra\"".into(), wider)],
        ..Db::default()
    };
    (app, db)
}

fn catalog_with_extra() -> Catalog {
    let mut model = common::orders();
    model.fields.push(common::field("note", v2_db::model::Kind::Text, true));
    model.fields.push(common::field("extra", v2_db::model::Kind::Text, true));
    Catalog { models: vec![model] }
}

#[test]
fn a_locked_table_is_tried_again_and_then_given_up() {
    let locked = "Contended(\"canceling statement due to lock timeout\")";
    let (app, mut db) = added_column();
    db.faults.push(("ADD COLUMN".into(), locked.into(), 2));
    let answer = app.run(&mut db, &catalog_with_extra(), &["migrate"], "release", &Options::default());
    assert_eq!(answer.expect("applied").0, 0);
    assert_eq!((db.ran("ROLLBACK"), db.pauses.len()), (2, 2));
    assert!(db.pauses[1] > db.pauses[0], "the pause grows");

    let (app, mut db) = added_column();
    db.faults.push(("ADD COLUMN".into(), locked.into(), 100));
    let error = app.run(&mut db, &catalog_with_extra(), &["migrate"], "release", &Options::default());
    assert_eq!(error.expect_err("gave up"), Error::Locked);
    assert_eq!(db.ran("ADD COLUMN"), 6, "once and five times again");
}

#[test]
fn a_plan_of_safe_steps_needs_no_approval_in_release() {
    let (app, mut db) = added_column();
    let answer = app.run(&mut db, &catalog_with_extra(), &["migrate"], "release", &Options::default());
    assert_eq!(answer.expect("applied").0, 0);
    assert_eq!(db.history.len(), 2);
}

#[test]
fn a_plan_only_reads() {
    let (app, mut db) = added_column();
    let answer = app.run(&mut db, &catalog_with_extra(), &["migrate", "--plan"], "release", &Options::default());
    assert_eq!(answer.expect("looked").0, 0);
    assert_eq!(db.ran("BEGIN") + db.ran("pg_try_advisory_lock"), 0);
    assert_eq!(db.history.len(), 1);
}

#[test]
fn another_user_gives_the_app_rights_on_new_tables() {
    let app = App::new();
    let full = desired(&catalog(), &Postgres).expect("valid");
    app.revision(&[], &full);
    let mut db = Db { changes: vec![("CREATE TABLE public.\"orders\"".into(), full)], ..Db::default() };
    let options = Options { grant_to: Some("web".into()), ..Options::default() };
    migrate(&app, &mut db, &options).expect("applied");
    assert_eq!(db.ran("GRANT SELECT, INSERT, UPDATE, DELETE ON public.\"orders\" TO \"web\""), 1);
}

#[test]
fn the_keys_of_the_entry_are_read_and_checked() {
    let pairs = |key: &str, value: &str| vec![(key.to_owned(), value.to_owned())];
    let read = |key, value| Options::read("[db]", &pairs(key, value));
    assert!(!read("check", "false").expect("off").check);
    assert!(read("migrate", "start").expect("on").at_start);
    assert_eq!(read("migrate_wait", "5").expect("set").wait, Duration::from_secs(5));
    assert_eq!(read("migrate_lock_timeout", "0.5").expect("set").lock_timeout, Duration::from_millis(500));
    for (key, value) in [("check", "no"), ("migrate", "always"), ("migrate_wait", "-1"), ("migrate_lock_timeout", "0")] {
        assert!(read(key, value).is_err(), "{key} = {value}");
    }
}

/// PostgreSQL with the tables of the models and an index made by hand, no history.
#[test]
fn postgres_takes_over_and_keeps_what_was_made_by_hand() {
    let app = App::new();
    let mut schema = desired(&catalog(), &Postgres).expect("valid");
    let hand = " USING btree (status)".to_owned();
    schema.get_mut("orders").expect("table").indexes.insert("by_hand".into(), hand);
    let mut db = Db { schema, ..Db::default() };
    let call = |db: &mut Db, words: &[&str]| app.run(db, &catalog(), words, "dev", &Options::default());
    let (code, text) = call(&mut db, &["migrate"]).expect("taken over");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("by_hand"), "{text}");
    assert_eq!(db.kept, [("orders".to_owned(), "by_hand".to_owned())]);
    assert_eq!((db.history.len(), db.ran("DROP INDEX")), (1, 0));
    let (code, text) = call(&mut db, &["generate"]).expect("quiet");
    assert!(code == 0 && !text.contains("Generated"), "{text}");
}

#[test]
fn postgres_refuses_a_takeover_that_would_delete_or_convert() {
    for (column, text) in [("by_hand", "text"), ("status", "bytea")] {
        let app = App::new();
        let mut schema = desired(&catalog(), &Postgres).expect("valid");
        schema.get_mut("orders").expect("table").columns.insert(column.into(), text.into());
        let mut db = Db { schema, ..Db::default() };
        for words in [&["migrate"][..], &["migrate", "--approve", "anything"]] {
            let answer = app.run(&mut db, &catalog(), words, "dev", &Options::default());
            assert!(matches!(answer, Err(Error::Plan(_))), "{column}: {answer:?}");
        }
        assert!(db.history.is_empty() && db.ran("ALTER") == 0);
    }
}

/// A table with a hand-made index is renamed: what was kept goes with it.
#[test]
fn postgres_renames_a_table_that_has_a_kept_index() {
    let app = App::new();
    let full = desired(&catalog(), &Postgres).expect("valid");
    let mut models = catalog();
    models.models[0].table = "purchases".into();
    let renamed = desired(&models, &Postgres).expect("valid");
    let first = app.revision(&[], &full);
    let renames = [("orders".to_owned(), "purchases".to_owned())].into();
    let folder = app.folder.join("migrations");
    v2_migrate::append(&folder, std::slice::from_ref(&first), "rename", renamed.clone(), renames).expect("written");
    let by_hand = |mut schema: v2_migrate::Snapshot, table: &str| {
        let text = " USING btree (status)".to_owned();
        schema.get_mut(table).expect("table").indexes.insert("by_hand".into(), text);
        schema
    };
    let mut db = Db {
        schema: by_hand(full, "orders"),
        changes: vec![("RENAME TO".into(), by_hand(renamed, "purchases"))],
        ..Db::default()
    };
    let (_, plan) = app.run(&mut db, &models, &["migrate"], "dev", &Options::default()).expect("planned");
    let token = plan.split("--approve ").nth(1).and_then(|rest| rest.split(' ').next()).expect(&plan).to_owned();
    let words = ["migrate", "--approve", token.as_str()];
    let (code, text) = app.run(&mut db, &models, &words, "dev", &Options::default()).expect("renamed");
    assert_eq!(code, 0, "{text}");
    assert_eq!(db.kept, [("purchases".to_owned(), "by_hand".to_owned())]);
    let (code, text) = app.run(&mut db, &models, &["migrate"], "dev", &Options::default()).expect("quiet");
    assert_eq!(code, 0, "{text}");
}
