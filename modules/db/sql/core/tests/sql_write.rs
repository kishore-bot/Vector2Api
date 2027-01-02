//! SQL text of the write ops: one statement for many rows, owner checks, and
//! the names that the lists use.

mod common;

use common::{eq, owner, pg, pg_err, task};
use v2_db::model::{FieldId, Kind};
use v2_db::op::{Filter, Op, Owned, Put, Slot};
use v2_db::plan::Math;
use v2_sql::{Bind, Column};

fn owned_by_tenant() -> Owned {
    Owned {
        model: owner(),
        field: FieldId(5),
        filter: eq(1, 1),
    }
}

#[test]
fn insert_one_row_with_a_returning_list() {
    let op = Op::Insert {
        model: task(),
        values: vec![
            (FieldId(1), Put::Slot(Slot(0))),
            (FieldId(2), Put::Slot(Slot(1))),
        ],
        owned: vec![],
        give: vec![FieldId(0)],
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "INSERT INTO \"tasks\" (\"tenant\", \"k\") SELECT $1::uuid, $2::text RETURNING \"id\""
    );
    assert_eq!(c.binds[0], Bind { kind: Kind::Uuid, list: false });
    assert_eq!(c.binds[1], Bind { kind: Kind::Text, list: false });
    assert_eq!(c.columns, vec![Column::Field(FieldId(0))]);
}

#[test]
fn insert_with_no_values_uses_default_values() {
    let op = Op::Insert {
        model: task(),
        values: vec![],
        owned: vec![],
        give: vec![],
    };
    assert_eq!(pg(&op).sql, "INSERT INTO \"tasks\" DEFAULT VALUES");
}

#[test]
fn insert_with_owner_only_writes_when_the_owner_is_there() {
    let op = Op::Insert {
        model: task(),
        values: vec![(FieldId(5), Put::Slot(Slot(0)))],
        owned: vec![owned_by_tenant()],
        give: vec![],
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "INSERT INTO \"tasks\" (\"owner\") SELECT $1::uuid WHERE EXISTS (SELECT 1 FROM \"owners\" AS \"s1\" \
         WHERE \"s1\".\"id\" = $1::uuid AND (\"s1\".\"tenant\" = $2::uuid) FOR SHARE OF \"s1\")"
    );
}

#[test]
fn a_new_row_cannot_read_a_column() {
    let op = Op::Insert {
        model: task(),
        values: vec![(FieldId(3), Put::Column(FieldId(3)))],
        owned: vec![],
        give: vec![],
    };
    assert!(pg_err(&op).contains("a new row cannot use the value of val"));
}

#[test]
fn many_rows_are_one_statement_over_arrays() {
    let op = Op::InsertMany {
        model: task(),
        values: vec![(FieldId(2), Slot(0)), (FieldId(3), Slot(1))],
        owned: vec![],
        give: vec![FieldId(0)],
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "INSERT INTO \"tasks\" (\"k\", \"val\") SELECT \"s1\".\"v0\", \"s1\".\"v1\" \
         FROM unnest($1::text[], $2::bigint[]) WITH ORDINALITY AS \"s1\"(\"v0\", \"v1\", \"o\") \
         ORDER BY \"s1\".\"o\" RETURNING \"id\""
    );
    assert_eq!(c.binds[0], Bind { kind: Kind::Text, list: true });
    assert_eq!(c.binds[1], Bind { kind: Kind::Int, list: true });
}

#[test]
fn a_field_named_k_or_val_cannot_clash_with_the_list_names() {
    let op = Op::InsertMany {
        model: task(),
        values: vec![(FieldId(2), Slot(0))],
        owned: vec![],
        give: vec![],
    };
    let c = pg(&op);
    assert!(c.sql.contains("\"s1\".\"v0\""), "{}", c.sql);
    assert!(!c.sql.contains("\"s1\".\"k\""), "{}", c.sql);
}

#[test]
fn update_one_row_with_math_and_returning() {
    let op = Op::Update {
        model: task(),
        filter: eq(0, 1),
        set: vec![(
            FieldId(3),
            Put::Math {
                op: Math::Sub,
                left: Box::new(Put::Column(FieldId(3))),
                right: Box::new(Put::Slot(Slot(0))),
            },
        )],
        owned: vec![],
        give: vec![FieldId(3)],
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "UPDATE \"tasks\" AS \"s1\" SET \"val\" = (\"s1\".\"val\" - $1::bigint) \
         WHERE \"s1\".\"id\" = $2::bigint RETURNING \"s1\".\"val\""
    );
}

#[test]
fn update_with_owner_reads_the_owner_first_and_marks_changes() {
    let op = Op::Update {
        model: task(),
        filter: eq(0, 2),
        set: vec![(FieldId(5), Put::Slot(Slot(0)))],
        owned: vec![owned_by_tenant()],
        give: vec![],
    };
    let c = pg(&op);
    assert!(c.sql.starts_with("WITH s"), "{}", c.sql);
    assert!(c.sql.contains("AS MATERIALIZED (SELECT EXISTS (SELECT 1 FROM \"owners\""), "{}", c.sql);
    assert!(c.sql.contains("RETURNING 1 AS \"c0\""), "{}", c.sql);
    assert!(c.sql.contains("LEFT JOIN"), "{}", c.sql);
    assert_eq!(c.columns, vec![Column::Owner, Column::Changed]);
}

#[test]
fn update_many_locks_by_key_then_updates_in_one_statement() {
    let op = Op::UpdateMany {
        model: task(),
        filter: Filter::All(vec![]),
        key: Slot(0),
        set: vec![(FieldId(3), Slot(1))],
        owned: vec![],
        bump: None,
    };
    let c = pg(&op);
    assert!(c.sql.contains("unnest($1::bigint[], $2::bigint[]) AS \"x\"(\"v0\", \"v1\")"), "{}", c.sql);
    assert!(c.sql.contains("ORDER BY"), "{}", c.sql);
    assert!(c.sql.contains("FOR UPDATE OF"), "{}", c.sql);
    assert!(c.sql.contains("SET \"val\" ="), "{}", c.sql);
    assert_eq!(c.binds[0], Bind { kind: Kind::Int, list: true });
    assert_eq!(c.binds[1], Bind { kind: Kind::Int, list: true });
}

#[test]
fn update_many_with_a_uuid_key_casts_the_list_to_uuid() {
    let mut catalog = common::catalog();
    // Make the key of tasks a UUID, as a model may do.
    catalog.models[0].fields[0].kind = Kind::Uuid;
    let op = Op::UpdateMany {
        model: task(),
        filter: Filter::All(vec![]),
        key: Slot(0),
        set: vec![(FieldId(2), Slot(1))],
        owned: vec![],
        bump: None,
    };
    let c = v2_sql::compile(&catalog, &op, &v2_sql::Postgres).expect("compiles");
    assert!(c.sql.contains("unnest($1::uuid[], $2::text[])"), "{}", c.sql);
}

#[test]
fn delete_is_by_filter() {
    let op = Op::Delete {
        model: task(),
        filter: eq(0, 0),
    };
    assert_eq!(
        pg(&op).sql,
        "DELETE FROM \"tasks\" AS \"s1\" WHERE \"s1\".\"id\" = $1::bigint"
    );
}

#[test]
fn an_empty_update_is_refused() {
    let op = Op::Update {
        model: task(),
        filter: eq(0, 0),
        set: vec![],
        owned: vec![],
        give: vec![],
    };
    assert!(pg_err(&op).contains("needs at least one field"));
}

/// Many rows with an owner: the row comes from the list, so the list is not looked through
/// again for each row, and the number of rows is a limit, so that the plan is kept.
#[test]
fn many_rows_with_an_owner_look_each_owner_up_once() {
    let own = |key: Slot| Owned {
        model: owner(),
        field: FieldId(5),
        filter: Filter::All(vec![eq(1, 0), Filter::In { field: FieldId(0), slot: key }]),
    };
    let op = |key| Op::InsertMany {
        model: task(),
        values: vec![(FieldId(5), Slot(1)), (FieldId(2), Slot(2))],
        owned: vec![own(key)],
        give: vec![],
    };
    assert_eq!(
        pg(&op(Slot(1))).sql,
        "INSERT INTO \"tasks\" (\"owner\", \"k\") SELECT \"s1\".\"v0\", \"s1\".\"v1\" \
         FROM (SELECT * FROM unnest($2::uuid[], $3::text[]) WITH ORDINALITY AS \"x\"(\"v0\", \"v1\", \"o\") \
         LIMIT cardinality($2::uuid[])) AS \"s1\" \
         WHERE EXISTS (SELECT 1 FROM \"owners\" AS \"s2\" WHERE \"s2\".\"id\" = \"s1\".\"v0\" \
         AND ((\"s2\".\"tenant\" = $1::uuid)) FOR SHARE OF \"s2\") \
         ORDER BY \"s1\".\"o\""
    );
    // Another list is another rule: it stays.
    let other = pg(&op(Slot(3))).sql;
    assert!(other.contains("\"s2\".\"id\" = ANY("), "{other}");
}
