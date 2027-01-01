//! SQL text of the read ops. The statements are checked by PostgreSQL in the
//! v2-postgres tests, so these only pin the parts that must not drift.

mod common;

use common::{eq, owner, pg, pg_err, task};
use v2_db::model::FieldId;
use v2_db::op::{Filter, Op, Slot};
use v2_db::plan::{Order, Sign, Sum};
use v2_sql::{Bind, Column};
use v2_db::model::Kind;

#[test]
fn select_adds_no_condition_of_its_own() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0), FieldId(2)],
        filter: Filter::All(vec![eq(2, 0), eq(1, 1)]),
        order: vec![Order { field: FieldId(0), down: false }],
        limit: Slot(2),
        lock: false,
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "SELECT \"s1\".\"id\", \"s1\".\"k\" FROM \"tasks\" AS \"s1\" \
         WHERE (\"s1\".\"k\" = $1::text) AND (\"s1\".\"tenant\" = $2::uuid) \
         ORDER BY \"s1\".\"id\" ASC NULLS LAST LIMIT $3::bigint"
    );
    assert_eq!(
        c.binds,
        vec![
            Bind { kind: Kind::Text, list: false },
            Bind { kind: Kind::Uuid, list: false },
            Bind { kind: Kind::Int, list: false },
        ]
    );
    assert_eq!(c.columns, vec![Column::Field(FieldId(0)), Column::Field(FieldId(2))]);
}

#[test]
fn lock_is_by_key_and_has_no_limit() {
    let c = pg(&Op::Lock { model: task(), filter: Filter::All(vec![]) });
    assert_eq!(
        c.sql,
        "SELECT 1 FROM \"tasks\" AS \"s1\" WHERE TRUE ORDER BY \"s1\".\"id\" ASC FOR UPDATE OF \"s1\""
    );
    assert!(c.binds.is_empty());
}

#[test]
fn locked_select_orders_by_key_and_locks_its_rows() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![]),
        order: vec![Order { field: FieldId(2), down: true }],
        limit: Slot(0),
        lock: true,
    };
    let c = pg(&op);
    assert!(c.sql.contains("ORDER BY \"s1\".\"id\" ASC LIMIT $1::bigint FOR UPDATE OF \"s1\""), "{}", c.sql);
}

#[test]
fn counts_share_one_statement_with_filter_marks() {
    let op = Op::Counts {
        model: task(),
        filter: eq(1, 0),
        marks: vec![
            Filter::Compare { field: FieldId(0), sign: Sign::Greater, slot: Slot(1) },
            Filter::Null { field: FieldId(3), empty: true },
        ],
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "SELECT count(*) FILTER (WHERE \"s1\".\"id\" > $2::bigint), \
         count(*) FILTER (WHERE \"s1\".\"val\" IS NULL) \
         FROM \"tasks\" AS \"s1\" WHERE (\"s1\".\"tenant\" = $1::uuid) AND \
         ((\"s1\".\"id\" > $2::bigint) OR (\"s1\".\"val\" IS NULL))"
    );
    assert_eq!(c.columns, vec![Column::Number(Kind::Int), Column::Number(Kind::Int)]);
}

#[test]
fn one_count_puts_its_condition_into_where() {
    let op = Op::Counts {
        model: task(),
        filter: eq(1, 0),
        marks: vec![Filter::Null { field: FieldId(3), empty: true }],
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "SELECT count(*) FROM \"tasks\" AS \"s1\" \
         WHERE (\"s1\".\"tenant\" = $1::uuid) AND (\"s1\".\"val\" IS NULL)"
    );
}

#[test]
fn a_count_without_a_condition_keeps_every_row_of_the_others() {
    let op = Op::Counts {
        model: task(),
        filter: eq(1, 0),
        marks: vec![Filter::All(vec![]), Filter::Null { field: FieldId(3), empty: true }],
    };
    let c = pg(&op);
    assert!(c.sql.ends_with("FROM \"tasks\" AS \"s1\" WHERE \"s1\".\"tenant\" = $1::uuid"), "{}", c.sql);
}

#[test]
fn group_names_outputs_by_place() {
    let op = Op::Group {
        model: task(),
        filter: Filter::All(vec![]),
        by: vec![FieldId(2)],
        sums: vec![(Sum::Count, None), (Sum::Sum, Some(FieldId(3)))],
        order: vec![(1, true)],
        limit: Slot(0),
    };
    let c = pg(&op);
    assert_eq!(
        c.sql,
        "SELECT \"s1\".\"k\", count(*), CAST(sum(\"s1\".\"val\") AS bigint) FROM \"tasks\" AS \"s1\" \
         WHERE TRUE GROUP BY \"s1\".\"k\" ORDER BY 2 DESC LIMIT $1::bigint"
    );
}

#[test]
fn group_sum_without_a_field_is_refused() {
    let op = Op::Group {
        model: task(),
        filter: Filter::All(vec![]),
        by: vec![],
        sums: vec![(Sum::Average, None)],
        order: vec![],
        limit: Slot(0),
    };
    assert!(pg_err(&op).contains("needs a field"));
}

#[test]
fn page_is_keyset_with_mixed_directions_and_nulls() {
    let op = Op::Page {
        model: task(),
        fields: vec![FieldId(0), FieldId(2)],
        filter: Filter::All(vec![]),
        order: vec![
            Order { field: FieldId(3), down: true },
            Order { field: FieldId(0), down: false },
        ],
        after: vec![Slot(0), Slot(1)],
        limit: Slot(2),
    };
    let c = pg(&op);
    assert!(
        c.sql.contains(
            "ORDER BY \"s1\".\"val\" DESC NULLS FIRST, \"s1\".\"id\" ASC NULLS LAST LIMIT $3::bigint"
        ),
        "{}",
        c.sql
    );
    // The first page has an empty last cursor value; the guard lets it through.
    assert!(c.sql.contains("$2::bigint IS NULL OR ("), "{}", c.sql);
    assert_eq!(c.binds.len(), 3);
    assert_eq!(c.binds[0], Bind { kind: Kind::Int, list: false });
    assert_eq!(c.columns.len(), 4);
}

#[test]
fn page_needs_a_key_at_the_end() {
    let op = Op::Page {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![]),
        order: vec![Order { field: FieldId(3), down: false }],
        after: vec![Slot(0)],
        limit: Slot(1),
    };
    assert!(pg_err(&op).contains("never empty"));
}

#[test]
fn an_in_list_is_an_array_parameter() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::In { field: FieldId(1), slot: Slot(0) },
        order: vec![],
        limit: Slot(1),
        lock: false,
    };
    let c = pg(&op);
    assert!(c.sql.contains("\"s1\".\"tenant\" = ANY($1::uuid[])"), "{}", c.sql);
    assert_eq!(c.binds[0], Bind { kind: Kind::Uuid, list: true });
}

#[test]
fn in_rows_nests_a_scope_for_the_other_model() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::InRows {
            field: FieldId(5),
            model: owner(),
            take: FieldId(0),
            filter: Box::new(eq(2, 0)),
        },
        order: vec![],
        limit: Slot(1),
        lock: false,
    };
    let c = pg(&op);
    assert!(
        c.sql.contains(
            "\"s1\".\"owner\" IN (SELECT \"s2\".\"id\" FROM \"owners\" AS \"s2\" WHERE \"s2\".\"name\" = $1::text)"
        ),
        "{}",
        c.sql
    );
}

#[test]
fn text_operators_are_plain_functions() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![
            Filter::Contains { field: FieldId(2), slot: Slot(0), fold: false },
            Filter::StartsWith { field: FieldId(2), slot: Slot(1), fold: false },
            Filter::Search { field: FieldId(2), slot: Slot(2) },
        ]),
        order: vec![],
        limit: Slot(3),
        lock: false,
    };
    let c = pg(&op);
    assert!(c.sql.contains("strpos(\"s1\".\"k\", $1::text) > 0"), "{}", c.sql);
    assert!(c.sql.contains("starts_with(\"s1\".\"k\", $2::text)"), "{}", c.sql);
    assert!(c.sql.contains("plainto_tsquery('simple', $3::text)"), "{}", c.sql);
}

#[test]
fn text_without_case_is_like_on_lower_with_the_signs_escaped() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![
            Filter::Contains { field: FieldId(2), slot: Slot(0), fold: true },
            Filter::StartsWith { field: FieldId(2), slot: Slot(1), fold: true },
        ]),
        order: vec![],
        limit: Slot(2),
        lock: false,
    };
    let c = pg(&op);
    assert!(c.sql.contains("lower(\"s1\".\"k\") LIKE '%' || replace("), "{}", c.sql);
    assert!(c.sql.contains("lower(\"s1\".\"k\") LIKE replace("), "{}", c.sql);
    // `\`, `%` and `_` of the value are never signs of the pattern.
    let escaped = r"replace(replace(replace(lower($1::text), '\', '\\'), '%', '\%'), '_', '\_')";
    assert!(c.sql.contains(escaped), "{}", c.sql);
}

#[test]
fn contains_needs_a_text_field() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::Contains { field: FieldId(3), slot: Slot(0), fold: false },
        order: vec![],
        limit: Slot(1),
        lock: false,
    };
    assert!(pg_err(&op).contains("needs a text field"));
}

#[test]
fn one_slot_cannot_hold_two_kinds() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![eq(0, 0), eq(2, 0)]),
        order: vec![],
        limit: Slot(1),
        lock: false,
    };
    assert!(pg_err(&op).contains("give each value one kind"));
}

#[test]
fn a_gap_in_the_slots_is_refused() {
    let op = Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![]),
        order: vec![],
        limit: Slot(1),
        lock: false,
    };
    assert!(pg_err(&op).contains("never used"));
}

#[test]
fn a_hostile_name_stays_one_name() {
    // Names come from the catalog, but a quote in one must not end it.
    let mut catalog = common::catalog();
    catalog.models[0].table = "we\"ird; DROP TABLE x".into();
    let op = Op::Delete { model: task(), filter: Filter::All(vec![]) };
    let c = v2_sql::compile(&catalog, &op, &v2_sql::Postgres).expect("compiles");
    assert_eq!(c.sql, "DELETE FROM \"we\"\"ird; DROP TABLE x\" AS \"s1\" WHERE TRUE");
}

#[test]
fn average_of_an_int_is_a_double() {
    let op = Op::Group {
        model: task(),
        filter: Filter::All(vec![]),
        by: vec![],
        sums: vec![(Sum::Average, Some(FieldId(3)))],
        order: vec![],
        limit: Slot(0),
    };
    let c = pg(&op);
    assert!(
        c.sql.starts_with("SELECT CAST(avg(\"s1\".\"val\") AS double precision) FROM"),
        "{}",
        c.sql
    );
}

#[test]
fn equal_or_empty_names_the_parameter_twice() {
    use v2_sql::Dialect;
    assert_eq!(
        v2_sql::Postgres.equal_or_empty("\"s1\".\"val\"", "$1", Kind::Text),
        "(\"s1\".\"val\" = $1 OR ($1 IS NULL AND \"s1\".\"val\" IS NULL))"
    );
}

#[test]
fn same_filter_on_a_nullable_field_matches_an_empty_value() {
    let op = Op::Lock {
        model: task(),
        filter: Filter::Same {
            field: FieldId(3),
            sign: Sign::Equal,
            slot: Slot(0),
        },
    };
    let c = pg(&op);
    assert!(
        c.sql.starts_with("SELECT 1 FROM \"tasks\" AS \"s1\" WHERE (\"s1\".\"val\" = "),
        "{}",
        c.sql
    );
    assert!(
        c.sql.contains(" OR ($") && c.sql.contains(" IS NULL AND \"s1\".\"val\" IS NULL))"),
        "{}",
        c.sql
    );
    assert_eq!(c.binds.len(), 1);
}

#[test]
fn not_same_filter_negates_the_empty_match() {
    let op = Op::Lock {
        model: task(),
        filter: Filter::Same {
            field: FieldId(3),
            sign: Sign::NotEqual,
            slot: Slot(0),
        },
    };
    let c = pg(&op);
    // A NotEqual with an empty value matches a filled field: the SQL is `<>` plus
    // the IS NOT NULL case, not a negated `=`.
    assert!(c.sql.contains("(\"s1\".\"val\" <> "), "{}", c.sql);
    assert!(c.sql.contains("IS NOT NULL"), "{}", c.sql);
}

#[test]
fn an_empty_value_under_not_is_asked_with_a_case() {
    let same = Filter::Same { field: FieldId(3), sign: v2_db::plan::Sign::NotEqual, slot: Slot(0) };
    let c = pg(&Op::Lock { model: task(), filter: Filter::Not(Box::new(same)) });
    let wanted = "NOT (CASE WHEN $1::bigint IS NULL THEN \"s1\".\"val\" IS NOT NULL ELSE \"s1\".\"val\" <> $1::bigint END)";
    assert!(c.sql.contains(wanted), "{}", c.sql);
}
