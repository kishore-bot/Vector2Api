//! The plan: order and risk of each step, and the refusals.

use std::collections::BTreeMap;

use v2_migrate::{Loss, Risk, Snapshot, Table, plan};
use v2_sql::Postgres;

fn table(columns: &[(&str, &str)]) -> Table {
    let mut out = Table::default();
    for (name, text) in columns {
        out.columns.insert((*name).to_owned(), (*text).to_owned());
    }
    out
}

fn schema(name: &str, table: Table) -> Snapshot {
    let mut out = Snapshot::new();
    out.insert(name.to_owned(), table);
    out
}

fn none() -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[test]
fn a_new_table_is_a_safe_create() {
    let after = schema("orders", table(&[("id", "bigint NOT NULL")]));
    let steps = plan(&Postgres, &Snapshot::new(), &after, &none()).expect("planned");
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].risk, Risk::Safe);
    assert_eq!(steps[0].sql, "CREATE TABLE public.\"orders\" (\"id\" bigint NOT NULL)");
}

#[test]
fn a_dropped_table_is_destructive_and_names_what_it_loses() {
    let before = schema("orders", table(&[("id", "bigint NOT NULL")]));
    let steps = plan(&Postgres, &before, &Snapshot::new(), &none()).expect("planned");
    assert_eq!(steps[0].risk, Risk::Destructive);
    assert_eq!(steps[0].loss, Some(Loss::Table("orders".into())));
}

#[test]
fn a_dropped_column_is_destructive_and_a_nullable_new_column_is_safe() {
    let before = schema("orders", table(&[("id", "bigint NOT NULL"), ("note", "text")]));
    let after = schema("orders", table(&[("id", "bigint NOT NULL"), ("total", "numeric")]));
    let steps = plan(&Postgres, &before, &after, &none()).expect("planned");
    let drop = steps.iter().find(|s| s.sql.contains("DROP COLUMN")).expect("a drop");
    assert_eq!(drop.risk, Risk::Destructive);
    assert_eq!(drop.loss, Some(Loss::Column { table: "orders".into(), column: "note".into() }));
    let add = steps.iter().find(|s| s.sql.contains("ADD COLUMN")).expect("an add");
    assert_eq!(add.risk, Risk::Safe);
}

#[test]
fn a_new_not_null_column_needs_review_and_a_type_change_is_destructive() {
    let before = schema("orders", table(&[("code", "text NOT NULL")]));
    let after = schema("orders", table(&[("code", "bigint NOT NULL"), ("qty", "bigint NOT NULL")]));
    let steps = plan(&Postgres, &before, &after, &none()).expect("planned");
    let add = steps.iter().find(|s| s.sql.contains("ADD COLUMN")).expect("an add");
    assert_eq!(add.risk, Risk::Review);
    let change = steps.iter().find(|s| s.sql.contains(" TYPE ")).expect("a type change");
    assert_eq!(change.risk, Risk::Destructive);
    assert!(matches!(change.loss, Some(Loss::Type { .. })));
}

#[test]
fn steps_come_in_the_order_of_the_one_point_oh_plan() {
    let before = schema(
        "orders",
        Table {
            columns: [("id".to_owned(), "bigint NOT NULL".to_owned()), ("old".to_owned(), "text".to_owned())].into(),
            rules: [("orders_old_fkey".to_owned(), "FOREIGN KEY (\"old\") REFERENCES \"x\"(\"id\") ON DELETE CASCADE".to_owned())].into(),
            indexes: [("orders_old_idx".to_owned(), " USING btree (\"old\")".to_owned())].into(),
        },
    );
    let mut after = schema("orders", table(&[("id", "bigint NOT NULL"), ("fresh", "text")]));
    after.get_mut("orders").expect("table").indexes.insert("orders_fresh_idx".into(), " USING btree (\"fresh\")".into());
    after.get_mut("orders").expect("table").rules.insert("orders_pkey".into(), "PRIMARY KEY (\"id\")".into());
    let steps = plan(&Postgres, &before, &after, &none()).expect("planned");
    let position = |needle: &str| steps.iter().position(|s| s.sql.contains(needle)).expect(needle);
    assert!(position("DROP CONSTRAINT \"orders_old_fkey\"") < position("DROP INDEX"));
    assert!(position("DROP INDEX") < position("DROP COLUMN"));
    assert!(position("DROP COLUMN") < position("ADD COLUMN"));
    assert!(position("ADD COLUMN") < position("ADD CONSTRAINT \"orders_pkey\""));
    assert!(position("ADD CONSTRAINT \"orders_pkey\"") < position("CREATE INDEX \"orders_fresh_idx\""));
}

#[test]
fn a_rename_comes_first_and_keeps_the_rows() {
    let before = schema("orders", table(&[("code", "text")]));
    let after = schema("orders", table(&[("sku", "text")]));
    let renames = [("orders.code".to_owned(), "sku".to_owned())].into();
    let steps = plan(&Postgres, &before, &after, &renames).expect("planned");
    assert_eq!(steps[0].risk, Risk::Review);
    assert!(steps[0].sql.contains("RENAME COLUMN \"code\" TO \"sku\""));
    assert!(steps.iter().all(|s| !s.sql.contains("DROP COLUMN")));
}

#[test]
fn a_rename_to_an_existing_name_is_refused() {
    let before = schema("orders", table(&[("code", "text"), ("sku", "text")]));
    let after = schema("orders", table(&[("sku", "text")]));
    let renames = [("orders.code".to_owned(), "sku".to_owned())].into();
    let error = plan(&Postgres, &before, &after, &renames).expect_err("refused");
    assert!(error.to_string().contains("invalid rename"));
}

#[test]
fn an_index_text_that_is_not_a_model_index_is_refused_and_named() {
    let before = Snapshot::new();
    let mut table_after = table(&[("id", "bigint NOT NULL")]);
    table_after.indexes.insert("orders_bad_idx".into(), " USING hash (id)".into());
    let after = schema("orders", table_after);
    let error = plan(&Postgres, &before, &after, &none()).expect_err("refused");
    assert!(error.to_string().contains("orders"));
    assert!(error.to_string().contains("unsupported index"));
}
