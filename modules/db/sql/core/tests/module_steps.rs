//! The SQL of the steps of modules: `take`, `put` and the database clock.
//! Written only; the tests run after all coding is done.

mod common;

use common::{catalog, eq, lite, my, pg, task};
use v2_db::model::{FieldId, Kind};
use v2_db::op::{Filter, Op, Put, Slot};
use v2_db::plan::{Math, Order, Sign};
use v2_sql::{Arg, Column, Role, Script};

/// Takes the lowest `val` first and sets `deleted_at` to the clock plus slot 2.
fn take() -> Op {
    Op::Take {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![eq(1, 0)]),
        order: vec![Order { field: FieldId(3), down: false }],
        limit: Slot(1),
        set: vec![(FieldId(4), Put::Clock(Some(Slot(2))))],
    }
}

/// Adds (tenant, k), or counts `val` up.
fn put(set: bool) -> Op {
    let up = Put::Math {
        op: Math::Add,
        left: Box::new(Put::Column(FieldId(3))),
        right: Box::new(Put::Slot(Slot(2))),
    };
    Op::Upsert {
        model: task(),
        values: vec![(FieldId(1), Put::Slot(Slot(0))), (FieldId(2), Put::Slot(Slot(1)))],
        conflict: vec![FieldId(1), FieldId(2)],
        find: Filter::All(vec![eq(2, 1)]),
        guard: Filter::All(vec![eq(1, 0)]),
        set: if set { vec![(FieldId(3), up)] } else { Vec::new() },
        owned: Vec::new(),
        give: vec![FieldId(0)],
    }
}

fn roles(script: &Script) -> Vec<Role> {
    script.steps.iter().map(|step| step.role).collect()
}

#[test]
fn postgres_takes_free_rows_in_one_statement_in_the_old_order() {
    let found = pg(&take());
    assert_eq!(
        found.sql,
        "WITH \"s1\" AS MATERIALIZED (SELECT \"s2\".\"id\" AS \"k\", \"s2\".\"val\" AS \"o0\", \
         \"s2\".\"id\" AS \"o1\" FROM \"tasks\" AS \"s2\" WHERE (\"s2\".\"tenant\" = $1::uuid) \
         ORDER BY \"s2\".\"val\" ASC NULLS LAST, \"s2\".\"id\" ASC NULLS LAST LIMIT $2::bigint \
         FOR UPDATE OF \"s2\" SKIP LOCKED), \"s4\" AS (UPDATE \"tasks\" AS \"s3\" SET \"deleted_at\" = \
         (statement_timestamp() + $3::bigint * INTERVAL '1 second') FROM \"s1\" \
         WHERE \"s3\".\"id\" = \"s1\".\"k\" RETURNING \"s3\".\"id\" AS \"c0\", \"s1\".\"o0\" AS \"o0\", \
         \"s1\".\"o1\" AS \"o1\") SELECT \"s4\".\"c0\" FROM \"s4\" \
         ORDER BY \"s4\".\"o0\" ASC NULLS LAST, \"s4\".\"o1\" ASC NULLS LAST"
    );
    assert_eq!(found.columns, vec![Column::Field(FieldId(0))]);
    assert_eq!(found.binds[2].kind, Kind::Int);
}

#[test]
fn mysql_and_sqlite_take_by_the_keys_of_a_select() {
    for (script, locks) in [(my(&take()), true), (lite(&take()), false)] {
        assert_eq!(roles(&script), [Role::Keys, Role::Write, Role::Read]);
        assert_eq!(script.steps[0].sql.ends_with(" FOR UPDATE SKIP LOCKED"), locks);
        // The rows are read with their key last, and sorted by the order of the keys.
        assert_eq!(script.sort_by_key, Some(1));
        assert!(script.steps[2].args.iter().any(|arg| matches!(arg, Arg::Keys(_))));
    }
    assert!(my(&take()).steps[1].sql.contains("TIMESTAMPADD(SECOND, ?, UTC_TIMESTAMP(6))"));
    assert!(lite(&take()).steps[1].sql.contains("vector2_clock(?)"));
}

#[test]
fn postgres_puts_with_on_conflict_and_says_whether_the_row_is_new() {
    assert_eq!(
        pg(&put(true)).sql,
        "INSERT INTO \"tasks\" AS \"s1\" (\"tenant\", \"k\") SELECT $1::uuid, $2::text \
         ON CONFLICT (\"tenant\", \"k\") DO UPDATE SET \"val\" = (\"s1\".\"val\" + $3::bigint) \
         WHERE (\"s1\".\"tenant\" = $1::uuid) RETURNING \"s1\".\"id\", (\"s1\".xmax = 0)"
    );
}

#[test]
fn an_empty_set_still_gives_the_row_that_is_there() {
    let found = pg(&put(false));
    assert!(found.sql.contains("DO UPDATE SET \"tenant\" = \"s1\".\"tenant\""));
    assert_eq!(found.columns, vec![Column::Field(FieldId(0)), Column::Number(Kind::Bool)]);
}

#[test]
fn mysql_and_sqlite_find_then_add_or_change_and_never_use_the_upsert_of_the_database() {
    for script in [my(&put(true)), lite(&put(true))] {
        assert_eq!(roles(&script), [Role::Find, Role::AddNew, Role::ChangeFound, Role::Read]);
        for step in &script.steps {
            assert!(!step.sql.contains("ON DUPLICATE") && !step.sql.contains("ON CONFLICT"), "{}", step.sql);
        }
        // Every statement but the insert keeps the tenant rule.
        assert!([0, 2, 3].iter().all(|&at| script.steps[at].sql.contains("tenant")));
        assert!(script.steps[3].args.iter().any(|arg| matches!(arg, Arg::Added)));
    }
    assert!(my(&put(true)).steps[0].sql.ends_with(" FOR UPDATE"));
    assert_eq!(roles(&my(&put(false))), [Role::Find, Role::AddNew, Role::Read]);
}

#[test]
fn each_database_reads_its_own_clock() {
    let op = Op::Delete {
        model: task(),
        filter: Filter::All(vec![
            eq(1, 0),
            Filter::Clock { field: FieldId(4), sign: Sign::Less, plus: None },
        ]),
    };
    assert!(pg(&op).sql.contains("\"deleted_at\" < statement_timestamp()"));
    assert!(my(&op).steps[0].sql.contains("< UTC_TIMESTAMP(6)"));
    assert!(lite(&op).steps[0].sql.contains("< vector2_clock(0)"));
    assert!(!catalog().models.is_empty());
}

/// An add with the database clock: written by the statement, and read back.
#[test]
fn an_add_writes_the_database_clock_and_gives_it_back() {
    let add = Op::Insert {
        model: task(),
        values: vec![
            (FieldId(1), Put::Slot(Slot(0))),
            (FieldId(4), Put::Clock(Some(Slot(1)))),
            (FieldId(0), Put::Slot(Slot(2))),
        ],
        owned: Vec::new(),
        give: vec![FieldId(4)],
    };
    let found = pg(&add).sql;
    assert!(found.contains("statement_timestamp() + $2::bigint * INTERVAL '1 second'"), "{found}");
    assert!(found.contains("RETURNING \"deleted_at\""), "{found}");

    // SQLite gives it back in the insert; MySQL reads it from the row by its key.
    let sqlite = lite(&add);
    assert!(sqlite.steps[0].sql.contains("RETURNING \"deleted_at\""), "{}", sqlite.steps[0].sql);
    let mysql = my(&add);
    let read = &mysql.steps.last().expect("a read").sql;
    assert!(read.starts_with("SELECT") && read.contains("\"deleted_at\""), "{read}");
}
