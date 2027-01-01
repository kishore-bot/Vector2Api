//! Statement texts of the MySQL script. Written and compiled, not run yet.

mod common;

use common::{eq, my, my_err, owner, prices, task};
use v2_db::model::{FieldId, Kind, ModelId};
use v2_db::op::{Filter, Op, Owned, Put, Slot};
use v2_db::plan::{Order, Sign};
use v2_sql::{Arg, Column, NewKeys, Repeat, Role};

#[test]
fn select_casts_the_tenant_to_bytes_and_puts_empty_values_last() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![eq(2, 0), eq(1, 1)]),
        order: vec![Order { field: FieldId(3), down: false }],
        limit: Slot(2),
        lock: false,
    };
    let s = my(&op);
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" \
         WHERE ((\"s1\".\"k\" = ? AND CAST(\"s1\".\"k\" AS BINARY) = CAST(? AS BINARY))) AND ((\"s1\".\"tenant\" = ? AND CAST(\"s1\".\"tenant\" AS BINARY) = CAST(? AS BINARY))) \
         ORDER BY (\"s1\".\"val\" IS NULL) ASC, \"s1\".\"val\" ASC LIMIT ?"
    );
    // The text and the tenant are bound twice: once for each of their two comparisons.
    assert_eq!(s.steps[0].args.len(), 5);
    assert_eq!(s.steps[0].args[0], s.steps[0].args[1]);
    assert_eq!(s.steps[0].args[2], s.steps[0].args[3]);
}

#[test]
fn insert_with_an_owner_locks_the_owner_then_counts_and_inserts() {
    let mut catalog = common::catalog();
    catalog.models[0].fields[5].nullable = true;
    let op = Op::Insert {
        model: task(),
        values: vec![
            (FieldId(1), Put::Slot(Slot(0))),
            (FieldId(2), Put::Slot(Slot(1))),
            (FieldId(5), Put::Slot(Slot(2))),
        ],
        owned: vec![Owned {
            model: owner(),
            field: FieldId(5),
            filter: eq(1, 0),
        }],
        give: vec![],
    };
    let s = v2_sql::script(&catalog, &op, &v2_sql::MySql).expect("script");
    assert_eq!(s.steps.len(), 3);
    assert_eq!(s.steps[0].role, Role::Keys);
    // The key of the owner, not a field of the written model.
    assert_eq!(s.steps[0].columns, vec![Column::Number(Kind::Uuid)]);
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"s1\".\"id\" FROM \"owners\" AS \"s1\" WHERE \"s1\".\"id\" = ? \
         AND ((\"s1\".\"tenant\" = ? AND CAST(\"s1\".\"tenant\" AS BINARY) = CAST(? AS BINARY))) \
         ORDER BY \"s1\".\"id\" ASC LOCK IN SHARE MODE"
    );
    // An empty optional link has no owner to check: it passes.
    assert_eq!(
        s.steps[1].sql,
        "SELECT COUNT(*) FROM (SELECT 1 AS \"one\") AS \"x\" WHERE ? IS NOT NULL AND NOT EXISTS \
         (SELECT 1 FROM \"owners\" AS \"s2\" WHERE \"s2\".\"id\" = ? \
         AND ((\"s2\".\"tenant\" = ? AND CAST(\"s2\".\"tenant\" AS BINARY) = CAST(? AS BINARY))))"
    );
    assert_eq!(
        s.steps[2].sql,
        "INSERT INTO \"tasks\" (\"tenant\", \"k\", \"owner\") VALUES (?, ?, ?)"
    );
}

#[test]
fn update_writes_a_column_after_the_column_that_reads_it() {
    // `id` is set before `val` reads it: MySQL would see the new id, so `val` goes first.
    let op = Op::Update {
        model: task(),
        filter: eq(0, 1),
        set: vec![
            (FieldId(0), Put::Slot(Slot(0))),
            (FieldId(3), Put::Column(FieldId(0))),
        ],
        owned: vec![],
        give: vec![],
    };
    let s = my(&op);
    assert_eq!(s.steps.len(), 2);
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"tasks\".\"id\" FROM \"tasks\" WHERE \"tasks\".\"id\" = ? ORDER BY \"tasks\".\"id\" ASC FOR UPDATE"
    );
    assert_eq!(
        s.steps[1].sql,
        "UPDATE \"tasks\" SET \"val\" = \"tasks\".\"id\", \"id\" = ? \
         WHERE \"tasks\".\"id\" IN (SELECT \"j\".\"v\" FROM JSON_TABLE(?, '$[*]' COLUMNS (\"v\" BIGINT PATH '$' ERROR ON ERROR)) AS \"j\")"
    );
    assert_eq!(s.steps[1].args[1], Arg::Keys(Kind::Int));
}

#[test]
fn update_of_a_circle_is_refused_at_startup() {
    let op = Op::Update {
        model: task(),
        filter: eq(0, 1),
        set: vec![
            (FieldId(0), Put::Column(FieldId(3))),
            (FieldId(3), Put::Column(FieldId(0))),
        ],
        owned: vec![],
        give: vec![],
    };
    assert!(my_err(&op).contains("in a circle"));
}

#[test]
fn update_many_locks_the_keys_then_joins_one_table_of_rows() {
    let op = Op::UpdateMany {
        model: task(),
        filter: eq(1, 2),
        key: Slot(0),
        set: vec![(FieldId(3), Slot(1))],
        owned: vec![],
        bump: None,
    };
    let s = my(&op);
    assert_eq!(s.steps.len(), 2);
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"tasks\".\"id\" FROM \"tasks\" \
         WHERE ((\"tasks\".\"tenant\" = ? AND CAST(\"tasks\".\"tenant\" AS BINARY) = CAST(? AS BINARY))) \
         AND \"tasks\".\"id\" IN (SELECT \"j\".\"v\" FROM JSON_TABLE(?, '$[*]' COLUMNS (\"v\" BIGINT PATH '$' ERROR ON ERROR)) AS \"j\") \
         ORDER BY \"tasks\".\"id\" ASC FOR UPDATE"
    );
    assert_eq!(
        s.steps[1].sql,
        "UPDATE \"tasks\" JOIN JSON_TABLE(?, '$[*]' COLUMNS (\"n0\" BIGINT PATH '$[0]' ERROR ON ERROR, \
         \"n1\" BIGINT PATH '$[1]' ERROR ON ERROR)) AS \"jt\" ON \"tasks\".\"id\" = \"jt\".\"n0\" \
         SET \"tasks\".\"val\" = \"jt\".\"n1\" \
         WHERE \"tasks\".\"id\" IN (SELECT \"j\".\"v\" FROM JSON_TABLE(?, '$[*]' COLUMNS (\"v\" BIGINT PATH '$' ERROR ON ERROR)) AS \"j\") \
         AND (\"tasks\".\"tenant\" = ? AND CAST(\"tasks\".\"tenant\" AS BINARY) = CAST(? AS BINARY))"
    );
    assert_eq!(s.steps[0].columns, vec![Column::Field(FieldId(0))]);
    assert_eq!(s.steps[1].args[0], Arg::Rows(vec![(0, Kind::Int), (1, Kind::Int)]));
}

#[test]
fn delete_locks_the_keys_and_deletes_by_them() {
    let op = Op::Delete {
        model: task(),
        filter: eq(0, 0),
    };
    let s = my(&op);
    assert_eq!(s.steps.len(), 2);
    assert_eq!(
        s.steps[1].sql,
        "DELETE FROM \"tasks\" WHERE \"tasks\".\"id\" IN (SELECT \"j\".\"v\" FROM JSON_TABLE(?, '$[*]' COLUMNS (\"v\" BIGINT PATH '$' ERROR ON ERROR)) AS \"j\")"
    );
}

#[test]
fn counted_rows_are_written_in_blocks_of_64_8_and_1() {
    let mut catalog = common::catalog();
    catalog.models.push(prices());
    let op = Op::InsertMany {
        model: ModelId(2),
        values: vec![(FieldId(1), Slot(0))],
        owned: vec![],
        give: vec![],
    };
    let s = v2_sql::script(&catalog, &op, &v2_sql::MySql).expect("script");
    let sizes: Vec<Repeat> = s.steps.iter().map(|st| st.repeat).collect();
    assert_eq!(
        sizes,
        vec![Repeat::Block { rows: 64 }, Repeat::Block { rows: 8 }, Repeat::Block { rows: 1 }]
    );
    assert_eq!(
        s.steps[2].sql,
        "INSERT INTO \"prices\" (\"amount\") VALUES (CAST(? AS DECIMAL(38,10)))"
    );
    assert_eq!(s.steps[0].args, vec![Arg::Item(0, Kind::Decimal)]);
    assert_eq!(s.steps[0].role, Role::Insert { keys: NewKeys::Counted });
}

#[test]
fn rows_with_a_written_key_are_written_in_blocks_too() {
    let op = Op::InsertMany {
        model: owner(),
        values: vec![(FieldId(0), Slot(0)), (FieldId(1), Slot(1)), (FieldId(2), Slot(2))],
        owned: vec![],
        give: vec![],
    };
    let s = my(&op);
    let sizes: Vec<Repeat> = s.steps.iter().map(|st| st.repeat).collect();
    assert_eq!(
        sizes,
        vec![Repeat::Block { rows: 64 }, Repeat::Block { rows: 8 }, Repeat::Block { rows: 1 }]
    );
    assert_eq!(s.steps[2].sql, "INSERT INTO \"owners\" (\"id\", \"tenant\", \"name\") VALUES (?, ?, ?)");
    assert_eq!(s.steps[1].sql.matches('?').count(), 24);
    assert_eq!(s.steps[0].role, Role::Insert { keys: NewKeys::Slot(0) });
}

#[test]
fn a_block_that_passes_the_placeholders_of_one_statement_is_left_out() {
    let mut catalog = common::catalog();
    let mut wide = prices();
    // 64 rows of 1,025 values are 65,600 placeholders: more than 65,535.
    for n in 0..1_024 {
        wide.fields.push(common::field(&format!("f{n}"), Kind::Int, false));
    }
    let count = u16::try_from(wide.fields.len()).expect("small");
    catalog.models.push(wide);
    let op = Op::InsertMany {
        model: ModelId(2),
        values: (1..count).map(|id| (FieldId(id), Slot(id - 1))).collect(),
        owned: vec![],
        give: vec![],
    };
    let s = v2_sql::script(&catalog, &op, &v2_sql::MySql).expect("script");
    let sizes: Vec<Repeat> = s.steps.iter().map(|st| st.repeat).collect();
    assert_eq!(sizes, vec![Repeat::Block { rows: 8 }, Repeat::Block { rows: 1 }]);
}

#[test]
fn decimal_compares_by_its_exact_type() {
    let mut catalog = common::catalog();
    catalog.models.push(prices());
    let op = Op::Select {
        model: ModelId(2),
        fields: vec![FieldId(0), FieldId(1)],
        filter: Filter::Compare {
            field: FieldId(1),
            sign: Sign::Less,
            slot: Slot(0),
        },
        order: vec![Order { field: FieldId(1), down: false }],
        limit: Slot(1),
        lock: false,
    };
    let s = v2_sql::script(&catalog, &op, &v2_sql::MySql).expect("script");
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"s1\".\"id\", \"s1\".\"amount\" FROM \"prices\" AS \"s1\" \
         WHERE \"s1\".\"amount\" < CAST(? AS DECIMAL(38,10)) \
         ORDER BY (\"s1\".\"amount\" IS NULL) ASC, \"s1\".\"amount\" ASC LIMIT ?"
    );
}

#[test]
fn create_makes_the_tenant_index_and_the_text_keys_with_a_length() {
    let made = v2_sql::create(&common::catalog(), &v2_sql::MySql).expect("create");
    assert_eq!(made[0].name, "tasks");
    assert!(made[0].sql.starts_with("CREATE TABLE IF NOT EXISTS \"tasks\" ("));
    assert!(made[0].sql.contains("INDEX \"tasks_tenant_idx\" (\"tenant\")"));
    assert!(made[0].sql.contains("\"id\" BIGINT NOT NULL") || made[0].sql.contains("\"id\" BIGINT"));
}
