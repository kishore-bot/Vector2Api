//! The exact statements of SQLite for each kind of step (not run yet).

use std::collections::BTreeMap;

use v2_migrate::{Database, Risk, Snapshot, Step, Table};
use v2_sql::Sqlite;

fn table(columns: &[(&str, &str)], rules: &[(&str, &str)], indexes: &[(&str, &str)]) -> Table {
    let map = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
    Table { columns: map(columns), rules: map(rules), indexes: map(indexes) }
}

fn one(table: Table) -> Snapshot {
    Snapshot::from([("t".to_owned(), table)])
}

fn base() -> Table {
    table(&[("code", "TEXT NOT NULL"), ("id", "INTEGER PRIMARY KEY AUTOINCREMENT")], &[], &[])
}

fn plan(before: &Snapshot, after: &Snapshot, renames: &[(&str, &str)]) -> Vec<Step> {
    let renames: BTreeMap<String, String> =
        renames.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
    Sqlite.plan(before, after, &renames).expect("planned")
}

fn texts(steps: &[Step]) -> Vec<(Risk, &str)> {
    steps.iter().map(|step| (step.risk, step.sql.as_str())).collect()
}

#[test]
fn a_new_table_with_its_index_is_safe() {
    let target = table(
        &[("code", "TEXT NOT NULL"), ("id", "INTEGER PRIMARY KEY AUTOINCREMENT")],
        &[("t_code_key", "UNIQUE (\"code\")")],
        &[("t_code_idx", "(\"code\")")],
    );
    let steps = plan(&Snapshot::new(), &one(target), &[]);
    assert_eq!(
        texts(&steps),
        [
            (
                Risk::Safe,
                "CREATE TABLE \"t\" (\"code\" TEXT NOT NULL, \"id\" INTEGER PRIMARY KEY AUTOINCREMENT, \
                 CONSTRAINT \"t_code_key\" UNIQUE (\"code\"))"
            ),
            (Risk::Safe, "CREATE INDEX \"t_code_idx\" ON \"t\" (\"code\")"),
        ]
    );
}

#[test]
fn a_simple_column_is_added_by_alter_and_an_index_needs_a_person() {
    let mut target = base();
    target.columns.insert("note".into(), "TEXT".into());
    target.indexes.insert("t_note_idx".into(), "(\"note\")".into());
    let steps = plan(&one(base()), &one(target), &[]);
    assert_eq!(
        texts(&steps),
        [
            (Risk::Safe, "ALTER TABLE \"t\" ADD COLUMN \"note\" TEXT"),
            (Risk::Review, "CREATE INDEX \"t_note_idx\" ON \"t\" (\"note\")"),
        ]
    );
}

#[test]
fn a_removed_column_makes_the_table_new_and_keeps_the_last_number() {
    let target = table(&[("id", "INTEGER PRIMARY KEY AUTOINCREMENT")], &[], &[]);
    let steps = plan(&one(base()), &one(target), &[]);
    let sql: Vec<&str> = steps.iter().map(|step| step.sql.as_str()).collect();
    assert_eq!(sql[0], "CREATE TABLE \"_v2_new_t\" (\"id\" INTEGER PRIMARY KEY AUTOINCREMENT)");
    assert_eq!(sql[1], "INSERT INTO \"_v2_new_t\" (\"id\") SELECT \"id\" FROM \"t\"");
    assert!(sql[2].starts_with("UPDATE sqlite_sequence") && sql[3].starts_with("INSERT INTO sqlite_sequence"));
    assert_eq!(sql[4..], ["DROP TABLE \"t\"", "ALTER TABLE \"_v2_new_t\" RENAME TO \"t\""]);
    assert_eq!(steps[1].risk, Risk::Destructive);
    assert!(steps[1].reason.contains("copies every row") && steps[1].reason.contains("code"));
    assert_eq!(steps[4].rebuild.as_deref(), Some("t"));
}

#[test]
fn what_alter_cannot_add_makes_the_table_new() {
    for text in ["TEXT NOT NULL", "TEXT NOT NULL DEFAULT (strftime('%Y', 'now'))"] {
        let mut target = base();
        target.columns.insert("at".into(), text.into());
        let steps = plan(&one(base()), &one(target), &[]);
        assert!(steps.iter().any(|step| step.rebuild.is_some()), "{text}");
    }
    let mut target = base();
    target.rules.insert("t_code_key".into(), "UNIQUE (\"code\")".into());
    assert!(plan(&one(base()), &one(target), &[]).iter().all(|step| step.risk != Risk::Safe));
}

#[test]
fn a_renamed_column_is_renamed_and_not_copied() {
    let target = table(&[("name", "TEXT NOT NULL"), ("id", "INTEGER PRIMARY KEY AUTOINCREMENT")], &[], &[]);
    let steps = plan(&one(base()), &one(target), &[("t.code", "name")]);
    assert_eq!(texts(&steps), [(Risk::Review, "ALTER TABLE \"t\" RENAME COLUMN \"code\" TO \"name\"")]);
}

#[test]
fn a_dropped_table_is_destructive_and_a_bad_file_is_refused() {
    let steps = plan(&one(base()), &Snapshot::new(), &[]);
    assert_eq!(texts(&steps), [(Risk::Destructive, "DROP TABLE \"t\"")]);
    let bad = table(&[("id", "VARCHAR(9)")], &[], &[]);
    assert!(Sqlite.plan(&Snapshot::new(), &one(bad), &BTreeMap::new()).is_err());
}

#[test]
fn a_column_that_may_no_longer_be_empty_says_that_the_copy_fails_on_an_empty_row() {
    let mut old = base();
    old.columns.insert("note".into(), "TEXT".into());
    let mut new = base();
    new.columns.insert("note".into(), "TEXT NOT NULL DEFAULT 'x'".into());
    let steps = plan(&one(old), &one(new), &[]);
    let copy = steps.iter().find(|step| step.sql.starts_with("INSERT INTO")).expect("the copy");
    assert!(copy.reason.contains("fails when note has no value in a row"), "{}", copy.reason);
}

#[test]
fn a_new_table_that_keeps_no_column_deletes_the_rows_and_needs_the_approval() {
    let new = table(&[("key", "INTEGER PRIMARY KEY AUTOINCREMENT"), ("name", "TEXT")], &[], &[]);
    let steps = plan(&one(base()), &one(new), &[]);
    let lost: Vec<&Step> = steps.iter().filter(|step| step.risk == Risk::Destructive).collect();
    assert_eq!(lost.len(), 1, "{:?}", texts(&steps));
    assert!(lost[0].sql.starts_with("DROP TABLE") && lost[0].reason.contains("deletes all rows"), "{}", lost[0].reason);
}
