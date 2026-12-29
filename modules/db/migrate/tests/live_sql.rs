//! The catalog read: the names go in as placeholders, never inside the text.

mod common;

use std::collections::BTreeSet;

use v2_migrate::live;

#[test]
fn the_catalog_query_takes_one_placeholder_per_name_and_parses_rows() {
    let names: BTreeSet<String> = ["orders", "owners"].iter().map(|name| name.to_string()).collect();
    let rows = vec![
        vec!["orders".into(), "table".into(), String::new(), "rp".into()],
        vec!["orders".into(), "columns".into(), "id".into(), "bigint NOT NULL".into()],
        vec!["orders".into(), "rules".into(), "orders_pkey".into(), "PRIMARY KEY (id)".into()],
        vec!["orders".into(), "indexes".into(), "orders_code_idx".into(), " USING btree (code)".into()],
    ];
    let mut fake = common::Fake { seen: Vec::new(), reply: rows };
    let snapshot = common::block_on(live(&mut fake, &names)).expect("the rows are valid");

    let (sql, args) = &fake.seen[0];
    assert!(sql.contains("$1::text::name") && sql.contains("$2::text::name"));
    assert!(!sql.contains("orders"), "a name must never be written into the text");
    assert_eq!(args, &["orders".to_string(), "owners".to_string()]);
    assert_eq!(snapshot["orders"].columns["id"], "bigint NOT NULL");
    assert_eq!(snapshot["orders"].rules["orders_pkey"], "PRIMARY KEY (id)");
    assert_eq!(snapshot["orders"].indexes["orders_code_idx"], " USING btree (code)");
}

#[test]
fn a_table_that_is_not_regular_is_refused() {
    let names: BTreeSet<String> = ["orders".to_string()].into();
    let rows = vec![vec!["orders".into(), "table".into(), String::new(), "vp".into()]];
    let mut fake = common::Fake { seen: Vec::new(), reply: rows };
    let error = common::block_on(live(&mut fake, &names)).expect_err("a view is refused");
    assert!(error.to_string().contains("not a regular table"));
}
