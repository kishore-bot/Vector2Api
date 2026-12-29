//! Statement texts of the SQLite script. Written and compiled, not run yet.

mod common;

use common::{eq, lite, owner, prices, task};
use v2_db::model::{FieldId, Kind};
use v2_db::op::{Filter, Op, Owned, Put, Slot};
use v2_db::plan::{Order, Sign};
use v2_sql::{Arg, NewKeys, Repeat, Role};

fn owned_by_tenant_field() -> Owned {
    Owned {
        model: owner(),
        field: FieldId(5),
        filter: eq(1, 0),
    }
}

#[test]
fn select_keeps_the_tenant_and_puts_empty_values_last() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![eq(2, 0), eq(1, 1)]),
        order: vec![Order { field: FieldId(3), down: false }],
        limit: Slot(2),
        lock: false,
    };
    let s = lite(&op);
    assert_eq!(s.steps.len(), 1);
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" \
         WHERE (\"s1\".\"k\" = ?) AND (\"s1\".\"tenant\" = ?) \
         ORDER BY (\"s1\".\"val\" IS NULL) ASC, \"s1\".\"val\" ASC LIMIT ?"
    );
    assert_eq!(s.steps[0].args.len(), 3);
    assert_eq!(s.steps[0].args[1], Arg::Slot(1, v2_sql::Bind { kind: Kind::Uuid, list: false }));
}

#[test]
fn owner_is_checked_before_the_insert_and_the_insert_has_no_returning() {
    let op = Op::Insert {
        model: task(),
        values: vec![
            (FieldId(1), Put::Slot(Slot(0))),
            (FieldId(2), Put::Slot(Slot(1))),
            (FieldId(5), Put::Slot(Slot(2))),
        ],
        owned: vec![owned_by_tenant_field()],
        give: vec![],
    };
    let s = lite(&op);
    assert_eq!(s.steps.len(), 2);
    assert_eq!(
        s.steps[0].sql,
        "SELECT COUNT(*) FROM (SELECT 1 AS \"one\") AS \"x\" WHERE NOT EXISTS \
         (SELECT 1 FROM \"owners\" AS \"s1\" WHERE \"s1\".\"id\" = ? AND (\"s1\".\"tenant\" = ?))"
    );
    assert_eq!(s.steps[0].role, Role::Owner { field: FieldId(5) });
    assert_eq!(s.steps[0].args[0], Arg::Slot(2, v2_sql::Bind { kind: Kind::Uuid, list: false }));
    assert_eq!(
        s.steps[1].sql,
        "INSERT INTO \"tasks\" (\"tenant\", \"k\", \"owner\") VALUES (?, ?, ?)"
    );
    assert_eq!(s.steps[1].role, Role::Insert { keys: NewKeys::Unused });
}

#[test]
fn update_reads_its_own_table_in_a_subquery_without_a_wrapper() {
    let op = Op::Update {
        model: task(),
        filter: Filter::InRows {
            field: FieldId(0),
            model: task(),
            take: FieldId(0),
            filter: Box::new(eq(2, 0)),
        },
        set: vec![(FieldId(3), Put::Slot(Slot(1)))],
        owned: vec![],
        give: vec![],
    };
    let s = lite(&op);
    assert_eq!(s.steps.len(), 1);
    assert_eq!(
        s.steps[0].sql,
        "UPDATE \"tasks\" AS \"s1\" SET \"val\" = ? \
         WHERE \"s1\".\"id\" IN (SELECT \"s2\".\"id\" FROM \"tasks\" AS \"s2\" WHERE \"s2\".\"k\" = ?)"
    );
    assert_eq!(s.steps[0].args[0], Arg::Slot(1, v2_sql::Bind { kind: Kind::Int, list: false }));
}

#[test]
fn update_with_a_column_keeps_the_old_row_for_every_assignment() {
    let op = Op::Update {
        model: task(),
        filter: eq(0, 0),
        set: vec![
            (FieldId(0), Put::Slot(Slot(0))),
            (FieldId(3), Put::Column(FieldId(0))),
        ],
        owned: vec![],
        give: vec![],
    };
    let s = lite(&op);
    assert_eq!(
        s.steps[0].sql,
        "UPDATE \"tasks\" AS \"s1\" SET \"id\" = ?, \"val\" = \"s1\".\"id\" WHERE \"s1\".\"id\" = ?"
    );
}

#[test]
fn insert_many_runs_one_prepared_insert_for_each_row() {
    let op = Op::InsertMany {
        model: task(),
        values: vec![(FieldId(1), Slot(0)), (FieldId(2), Slot(1))],
        owned: vec![],
        give: vec![],
    };
    let s = lite(&op);
    assert_eq!(s.steps.len(), 1);
    assert_eq!(s.steps[0].repeat, Repeat::Each);
    assert_eq!(s.steps[0].sql, "INSERT INTO \"tasks\" (\"tenant\", \"k\") VALUES (?, ?)");
    assert_eq!(
        s.steps[0].args,
        vec![Arg::Item(0, Kind::Uuid), Arg::Item(1, Kind::Text)]
    );
    assert_eq!(s.sort_by_key, None);
}

#[test]
fn delete_keeps_the_tenant_condition() {
    let op = Op::Delete {
        model: task(),
        filter: eq(1, 0),
    };
    let s = lite(&op);
    assert_eq!(s.steps[0].sql, "DELETE FROM \"tasks\" AS \"s1\" WHERE \"s1\".\"tenant\" = ?");
    assert_eq!(s.steps[0].role, Role::Write);
}

#[test]
fn lock_is_no_statement_on_sqlite() {
    let op = Op::Lock {
        model: task(),
        filter: eq(1, 0),
    };
    assert!(lite(&op).steps.is_empty());
}

#[test]
fn decimals_compare_and_sort_by_their_value() {
    let mut catalog = common::catalog();
    catalog.models.push(prices());
    let op = Op::Select {
        model: v2_db::model::ModelId(2),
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
    let s = v2_sql::script(&catalog, &op, &v2_sql::Sqlite).expect("script");
    assert_eq!(
        s.steps[0].sql,
        "SELECT \"s1\".\"id\", \"s1\".\"amount\" FROM \"prices\" AS \"s1\" \
         WHERE vector2_sort(\"s1\".\"amount\") < vector2_sort(?) \
         ORDER BY (vector2_sort(\"s1\".\"amount\") IS NULL) ASC, vector2_sort(\"s1\".\"amount\") ASC LIMIT ?"
    );
}

#[test]
fn create_makes_each_table_then_its_index() {
    let made = v2_sql::create(&common::catalog(), &v2_sql::Sqlite).expect("create");
    let names: Vec<&str> = made.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, vec!["tasks", "tasks_tenant_idx", "owners", "owners_tenant_idx"]);
    assert_eq!(
        made[1].sql,
        "CREATE INDEX IF NOT EXISTS \"tasks_tenant_idx\" ON \"tasks\" (\"tenant\")"
    );
}
