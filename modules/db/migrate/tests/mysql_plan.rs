//! The exact statements of MySQL and MariaDB for each kind of step (not run yet).

use std::collections::BTreeMap;

use v2_migrate::{Database, Risk, Snapshot, Step, Table};
use v2_sql::MySql;

fn table(columns: &[(&str, &str)], rules: &[(&str, &str)], indexes: &[(&str, &str)]) -> Table {
    let map = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
    Table { columns: map(columns), rules: map(rules), indexes: map(indexes) }
}

fn one(table: Table) -> Snapshot {
    Snapshot::from([("t".to_owned(), table)])
}

fn base() -> Table {
    table(&[("code", "VARCHAR(255) NOT NULL"), ("id", "BIGINT NOT NULL AUTO_INCREMENT")], &[], &[])
}

fn plan(before: &Snapshot, after: &Snapshot, renames: &[(&str, &str)]) -> Vec<Step> {
    let renames: BTreeMap<String, String> =
        renames.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
    MySql.plan(before, after, &renames).expect("planned")
}

fn texts(steps: &[Step]) -> Vec<(Risk, &str)> {
    steps.iter().map(|step| (step.risk, step.sql.as_str())).collect()
}

#[test]
fn a_column_and_an_index_are_added_beside_the_traffic() {
    let mut target = base();
    target.columns.insert("note".into(), "TEXT".into());
    target.indexes.insert("t_code_idx".into(), "(\"code\")".into());
    assert_eq!(
        texts(&plan(&one(base()), &one(target), &[])),
        [
            (Risk::Safe, "ALTER TABLE \"t\" ADD COLUMN \"note\" TEXT, ALGORITHM=INPLACE, LOCK=NONE"),
            (Risk::Safe, "CREATE INDEX \"t_code_idx\" ON \"t\" (\"code\") ALGORITHM=INPLACE LOCK=NONE"),
        ]
    );
}

#[test]
fn what_blocks_or_loses_is_never_safe() {
    let mut target = base();
    target.columns.insert("code".into(), "BIGINT NOT NULL".into());
    target.columns.insert("at".into(), "DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6)".into());
    target.indexes.insert("t_code_search".into(), "FULLTEXT (\"code\")".into());
    let steps = plan(&one(base()), &one(target), &[]);
    assert!(steps.iter().all(|step| step.risk != Risk::Safe), "{steps:?}");
    assert!(steps.iter().all(|step| !step.sql.contains("LOCK=NONE")), "{steps:?}");
    let gone = table(&[("id", "BIGINT NOT NULL AUTO_INCREMENT")], &[], &[]);
    assert_eq!(
        texts(&plan(&one(base()), &one(gone), &[])),
        [(Risk::Destructive, "ALTER TABLE \"t\" DROP COLUMN \"code\", ALGORITHM=INPLACE, LOCK=NONE")]
    );
}

#[test]
fn a_new_index_is_there_before_the_old_one_goes() {
    let mut before = base();
    before.indexes.insert("old_idx".into(), "(\"code\")".into());
    let mut after = base();
    after.indexes.insert("new_idx".into(), "(\"code\")".into());
    let steps = plan(&one(before), &one(after), &[]);
    assert!(steps[0].sql.starts_with("CREATE INDEX \"new_idx\""));
    assert!(steps[1].sql.starts_with("DROP INDEX \"old_idx\""));
}

#[test]
fn links_of_new_tables_come_after_every_table() {
    let link = "FOREIGN KEY (\"other\") REFERENCES \"t\" (\"id\") ON DELETE CASCADE";
    let child = table(&[("other", "BIGINT")], &[("s_other_fkey", link)], &[]);
    let mut after = one(base());
    after.insert("s".into(), child);
    let steps = plan(&Snapshot::new(), &after, &[]);
    assert!(steps[0].sql.starts_with("CREATE TABLE \"s\" (\"other\" BIGINT) ENGINE=InnoDB"));
    assert!(steps[1].sql.starts_with("CREATE TABLE \"t\""));
    assert_eq!(steps[2].sql, format!("ALTER TABLE \"s\" ADD CONSTRAINT \"s_other_fkey\" {link}"));
    assert!(steps.iter().all(|step| step.risk == Risk::Safe));
}

#[test]
fn a_renamed_column_keeps_its_values() {
    let target = table(&[("name", "VARCHAR(255) NOT NULL"), ("id", "BIGINT NOT NULL AUTO_INCREMENT")], &[], &[]);
    let steps = plan(&one(base()), &one(target), &[("t.code", "name")]);
    assert_eq!(texts(&steps), [(Risk::Review, "ALTER TABLE \"t\" RENAME COLUMN \"code\" TO \"name\"")]);
}
