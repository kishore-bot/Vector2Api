//! The rules that fail in silence, as texts for SQLite and MySQL: the tenant in
//! every statement, empty values in the order and in a page, decimals, columns
//! that change places, rows that read their own table, many rows, and search.
//! Written and compiled, not run yet.

mod common;

use common::{catalog, eq, lite, my, my_err, owner, prices, task};
use v2_db::model::{Catalog, FieldId, Kind, Made, ModelId, OnDelete, Reference};
use v2_db::op::{Filter, Op, Owned, Put, Slot};
use v2_db::plan::{Order, Sign, Sum};
use v2_sql::{Arg, Bind, Column, MySql, Repeat, Role, Script, ScriptDialect, Sqlite};

/// `(t = ? AND CAST(t AS BINARY) = CAST(? AS BINARY))` for the alias `a`.
fn tenant(a: &str) -> String {
    format!("(\"{a}\".\"tenant\" = ? AND CAST(\"{a}\".\"tenant\" AS BINARY) = CAST(? AS BINARY))")
}

/// `JSON_TABLE` of one column of `kind`.
fn table_of(kind: &str) -> String {
    format!("JSON_TABLE(?, '$[*]' COLUMNS (\"v\" {kind} PATH '$' ERROR ON ERROR)) AS \"j\"")
}

const EACH: &str = "(SELECT value AS \"v\" FROM json_each(?)) AS \"j\"";

fn scripted(catalog: &Catalog, op: &Op, d: &dyn ScriptDialect) -> Script {
    v2_sql::script(catalog, op, d).expect("script")
}

fn with_prices() -> Catalog {
    let mut out = catalog();
    out.models.push(prices());
    out
}

const PRICES: ModelId = ModelId(2);

fn page(down: bool) -> Op {
    Op::Page {
        model: task(),
        fields: vec![FieldId(0)],
        filter: eq(1, 0),
        order: vec![Order { field: FieldId(3), down }, Order { field: FieldId(0), down: false }],
        after: vec![Slot(1), Slot(2)],
        limit: Slot(3),
    }
}

#[test]
fn a_page_goes_on_after_an_empty_value_which_is_the_largest() {
    let keyset = |same: &str| {
        format!(
            "(? IS NULL OR (((? IS NOT NULL AND (\"s1\".\"val\" IS NULL OR \"s1\".\"val\" > ?))) OR \
             ((\"s1\".\"val\" {same} ?) AND (? IS NOT NULL AND (\"s1\".\"id\" IS NULL OR \"s1\".\"id\" > ?)))))"
        )
    };
    let order = " ORDER BY (\"s1\".\"val\" IS NULL) ASC, \"s1\".\"val\" ASC, \
                 (\"s1\".\"id\" IS NULL) ASC, \"s1\".\"id\" ASC LIMIT ?";
    let head = "SELECT \"s1\".\"id\", \"s1\".\"val\", \"s1\".\"id\" FROM \"tasks\" AS \"s1\" WHERE";
    assert_eq!(
        lite(&page(false)).steps[0].sql,
        format!("{head} (\"s1\".\"tenant\" = ?) AND {}{order}", keyset("IS"))
    );
    assert_eq!(
        my(&page(false)).steps[0].sql,
        format!("{head} ({}) AND {}{order}", tenant("s1"), keyset("<=>"))
    );
}

#[test]
fn a_page_that_goes_down_starts_with_the_empty_values() {
    let sql = &lite(&page(true)).steps[0].sql;
    assert!(sql.contains("(\"s1\".\"val\" IS NOT NULL AND (? IS NULL OR \"s1\".\"val\" < ?))"));
    assert!(sql.contains("ORDER BY (\"s1\".\"val\" IS NULL) DESC, \"s1\".\"val\" DESC,"));
}

fn sums_of_amounts() -> Op {
    let amount = Some(FieldId(1));
    Op::Group {
        model: PRICES,
        filter: Filter::All(vec![]),
        by: vec![FieldId(1)],
        sums: vec![
            (Sum::Sum, amount),
            (Sum::Average, amount),
            (Sum::Least, amount),
            (Sum::Most, amount),
            (Sum::CountDistinct, amount),
        ],
        order: vec![(1, true)],
        limit: Slot(0),
    }
}

#[test]
fn decimals_group_add_up_and_sort_by_their_value() {
    let catalog = with_prices();
    assert_eq!(
        scripted(&catalog, &sums_of_amounts(), &Sqlite).steps[0].sql,
        "SELECT \"s1\".\"amount\", vector2_sum(\"s1\".\"amount\"), vector2_avg(\"s1\".\"amount\"), \
         vector2_min(\"s1\".\"amount\"), vector2_max(\"s1\".\"amount\"), \
         count(DISTINCT vector2_sort(\"s1\".\"amount\")) FROM \"prices\" AS \"s1\" WHERE TRUE \
         GROUP BY vector2_sort(\"s1\".\"amount\") \
         ORDER BY (vector2_sort(vector2_sum(\"s1\".\"amount\")) IS NULL) DESC, \
         vector2_sort(vector2_sum(\"s1\".\"amount\")) DESC LIMIT ?"
    );
    assert_eq!(
        scripted(&catalog, &sums_of_amounts(), &MySql).steps[0].sql,
        "SELECT \"s1\".\"amount\", sum(\"s1\".\"amount\"), avg(\"s1\".\"amount\"), \
         min(\"s1\".\"amount\"), max(\"s1\".\"amount\"), count(DISTINCT \"s1\".\"amount\") \
         FROM \"prices\" AS \"s1\" WHERE TRUE GROUP BY \"s1\".\"amount\" \
         ORDER BY (sum(\"s1\".\"amount\") IS NULL) DESC, sum(\"s1\".\"amount\") DESC LIMIT ?"
    );
}

#[test]
fn decimals_in_a_list_and_in_rows_compare_by_their_value() {
    let catalog = with_prices();
    let op = Op::Delete {
        model: PRICES,
        filter: Filter::All(vec![
            Filter::In { field: FieldId(1), slot: Slot(0) },
            Filter::InRows {
                field: FieldId(1),
                model: PRICES,
                take: FieldId(1),
                filter: Box::new(Filter::All(vec![])),
            },
        ]),
    };
    assert_eq!(
        scripted(&catalog, &op, &Sqlite).steps[0].sql,
        format!(
            "DELETE FROM \"prices\" AS \"s1\" WHERE \
             (vector2_sort(\"s1\".\"amount\") IN (SELECT vector2_sort(\"j\".\"v\") FROM {EACH})) AND \
             (vector2_sort(\"s1\".\"amount\") IN (SELECT vector2_sort(\"s2\".\"amount\") \
             FROM \"prices\" AS \"s2\" WHERE TRUE))"
        )
    );
    let locked = &scripted(&catalog, &op, &MySql).steps[0].sql;
    assert!(locked.contains(&format!(
        "\"prices\".\"amount\" IN (SELECT \"j\".\"v\" FROM {})",
        table_of("DECIMAL(38,10)")
    )));
}

#[test]
fn swapped_columns_read_the_old_row_on_sqlite_and_are_refused_on_mysql() {
    let op = Op::Update {
        model: task(),
        filter: eq(1, 0),
        set: vec![(FieldId(0), Put::Column(FieldId(3))), (FieldId(3), Put::Column(FieldId(0)))],
        owned: vec![],
        give: vec![],
    };
    assert_eq!(
        lite(&op).steps[0].sql,
        "UPDATE \"tasks\" AS \"s1\" SET \"id\" = \"s1\".\"val\", \"val\" = \"s1\".\"id\" WHERE \"s1\".\"tenant\" = ?"
    );
    assert!(my_err(&op).contains("in a circle"));
}

/// The rows of the tenant whose id is in the rows of the same table.
fn own_rows() -> Filter {
    Filter::All(vec![
        eq(1, 0),
        Filter::InRows {
            field: FieldId(0),
            model: task(),
            take: FieldId(0),
            filter: Box::new(eq(2, 1)),
        },
    ])
}

#[test]
fn an_update_that_reads_its_own_table_locks_the_keys_first_on_mysql() {
    let op = Op::Update {
        model: task(),
        filter: own_rows(),
        set: vec![(FieldId(3), Put::Slot(Slot(2)))],
        owned: vec![],
        give: vec![FieldId(3)],
    };
    let s = my(&op);
    assert_eq!(s.steps.len(), 3);
    assert_eq!(
        s.steps[0].sql,
        format!(
            "SELECT \"tasks\".\"id\" FROM \"tasks\" WHERE ({}) AND (\"tasks\".\"id\" IN \
             (SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" WHERE \
             (\"s1\".\"k\" = ? AND CAST(\"s1\".\"k\" AS BINARY) = CAST(? AS BINARY)))) \
             ORDER BY \"tasks\".\"id\" ASC FOR UPDATE",
            tenant("tasks")
        )
    );
    assert_eq!(s.steps[0].columns, vec![Column::Field(FieldId(0))]);
    let by_keys = format!(
        "\"tasks\".\"id\" IN (SELECT \"j\".\"v\" FROM {}) AND {}",
        table_of("BIGINT"),
        tenant("tasks")
    );
    assert_eq!(s.steps[1].sql, format!("UPDATE \"tasks\" SET \"val\" = ? WHERE {by_keys}"));
    assert_eq!(
        s.steps[2].sql,
        format!("SELECT \"val\", \"tasks\".\"id\" FROM \"tasks\" WHERE {by_keys}")
    );
}

#[test]
fn many_rows_that_read_their_own_table_read_the_keys_before_the_first_change() {
    let op = Op::UpdateMany {
        model: task(),
        filter: Filter::All(vec![
            eq(1, 2),
            Filter::InRows {
                field: FieldId(0),
                model: task(),
                take: FieldId(0),
                filter: Box::new(eq(3, 3)),
            },
        ]),
        key: Slot(0),
        set: vec![(FieldId(3), Slot(1))],
        owned: vec![],
        bump: None,
    };
    let s = lite(&op);
    assert_eq!(s.steps.len(), 2);
    assert_eq!(s.steps[0].role, Role::Keys);
    assert_eq!(
        s.steps[0].sql,
        format!(
            "SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" WHERE ((\"s1\".\"tenant\" = ?) AND \
             (\"s1\".\"id\" IN (SELECT \"s2\".\"id\" FROM \"tasks\" AS \"s2\" WHERE \"s2\".\"val\" = ?))) \
             AND \"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {EACH}) ORDER BY \"s1\".\"id\" ASC"
        )
    );
    assert_eq!(s.steps[1].repeat, Repeat::Each);
    assert_eq!(
        s.steps[1].sql,
        format!(
            "UPDATE \"tasks\" AS \"s1\" SET \"val\" = ? WHERE (\"s1\".\"id\" = ?) AND \
             \"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {EACH}) AND \"s1\".\"tenant\" = ?"
        )
    );
    assert_eq!(
        s.steps[1].args,
        vec![
            Arg::Item(1, Kind::Int),
            Arg::Item(0, Kind::Int),
            Arg::Keys(Kind::Int),
            Arg::Slot(2, Bind { kind: Kind::Uuid, list: false }),
        ]
    );
}

#[test]
fn a_delete_by_keys_still_has_the_tenant() {
    let s = my(&Op::Delete { model: task(), filter: eq(1, 0) });
    assert_eq!(
        s.steps[1].sql,
        format!(
            "DELETE FROM \"tasks\" WHERE \"tasks\".\"id\" IN (SELECT \"j\".\"v\" FROM {}) AND {}",
            table_of("BIGINT"),
            tenant("tasks")
        )
    );
}

fn counted_insert() -> Op {
    Op::InsertMany {
        model: PRICES,
        values: vec![(FieldId(1), Slot(0))],
        owned: vec![],
        give: vec![FieldId(1)],
    }
}

#[test]
fn many_counted_rows_come_back_in_the_order_of_the_lists() {
    let catalog = with_prices();
    let lite = scripted(&catalog, &counted_insert(), &Sqlite);
    assert_eq!(lite.steps.len(), 1);
    assert_eq!(lite.steps[0].repeat, Repeat::Each);
    assert_eq!(lite.steps[0].sql, "INSERT INTO \"prices\" (\"amount\") VALUES (?) RETURNING \"amount\"");
    assert_eq!(lite.sort_by_key, None);

    let my = scripted(&catalog, &counted_insert(), &MySql);
    assert_eq!(my.steps.len(), 4);
    assert_eq!(my.steps[1].sql.matches('?').count(), 8);
    assert_eq!(
        my.steps[3].sql,
        format!(
            "SELECT \"s1\".\"amount\", \"s1\".\"id\" FROM \"prices\" AS \"s1\" \
             WHERE \"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {})",
            table_of("BIGINT")
        )
    );
    assert_eq!(my.sort_by_key, Some(1));
}

#[test]
fn the_read_back_of_an_insert_has_the_tenant() {
    let mut catalog = catalog();
    catalog.models[0].fields[0].made = Some(Made::Key);
    let op = Op::Insert {
        model: task(),
        values: vec![(FieldId(1), Put::Slot(Slot(0))), (FieldId(2), Put::Slot(Slot(1)))],
        owned: vec![],
        give: vec![FieldId(2)],
    };
    assert_eq!(
        scripted(&catalog, &op, &MySql).steps[1].sql,
        format!(
            "SELECT \"s1\".\"k\", \"s1\".\"id\" FROM \"tasks\" AS \"s1\" \
             WHERE \"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {}) AND {}",
            table_of("BIGINT"),
            tenant("s1")
        )
    );
}

fn rows_with_owners() -> Op {
    Op::InsertMany {
        model: task(),
        values: vec![(FieldId(5), Slot(0))],
        owned: vec![Owned {
            model: owner(),
            field: FieldId(5),
            filter: Filter::All(vec![eq(1, 1), Filter::In { field: FieldId(0), slot: Slot(0) }]),
        }],
        give: vec![],
    }
}

#[test]
fn the_owners_of_many_rows_are_checked_with_their_tenant() {
    let s = lite(&rows_with_owners());
    assert_eq!(s.steps.len(), 2);
    assert_eq!(
        s.steps[0].sql,
        format!(
            "SELECT COUNT(*) FROM (SELECT value AS \"v\" FROM json_each(?)) AS \"x\" WHERE NOT EXISTS \
             (SELECT 1 FROM \"owners\" AS \"s1\" WHERE \"s1\".\"id\" = \"x\".\"v\" AND \
             ((\"s1\".\"tenant\" = ?) AND (\"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {EACH}))))"
        )
    );
    let s = my(&rows_with_owners());
    assert_eq!(s.steps[0].role, Role::Keys);
    let ids = table_of("CHAR(36)");
    assert_eq!(
        s.steps[0].sql,
        format!(
            "SELECT \"s1\".\"id\" FROM \"owners\" AS \"s1\" WHERE \"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {ids}) \
             AND (({}) AND (\"s1\".\"id\" IN (SELECT \"j\".\"v\" FROM {ids}))) \
             ORDER BY \"s1\".\"id\" ASC LOCK IN SHARE MODE",
            tenant("s1")
        )
    );
}

fn search_of(filter: Filter) -> Op {
    Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter,
        order: vec![],
        limit: Slot(1),
        lock: false,
    }
}

const WORDS: &str = "REPLACE(RTRIM(REGEXP_REPLACE(CONCAT(' ', TRIM(REGEXP_REPLACE(COALESCE(?, ''), \
     '[^[:alnum:]]+', ' ')), ' '), ' [[:alnum:]]{1,2}(?= )', '')), ' ', ' +')";

#[test]
fn search_uses_the_full_text_index_with_every_long_word() {
    let mut catalog = catalog();
    catalog.models[0].fields[2].searchable = true;
    let op = search_of(Filter::Search { field: FieldId(2), slot: Slot(0) });
    assert_eq!(
        scripted(&catalog, &op, &MySql).steps[0].sql,
        format!(
            "SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" WHERE \
             MATCH (\"s1\".\"k\") AGAINST ({WORDS} IN BOOLEAN MODE) LIMIT ?"
        )
    );
    // Every other use of the column compares bytes.
    let op = search_of(eq(2, 0));
    assert_eq!(
        scripted(&catalog, &op, &MySql).steps[0].sql,
        "SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" WHERE (\"s1\".\"k\" COLLATE utf8mb4_bin = ? AND \
         CAST(\"s1\".\"k\" COLLATE utf8mb4_bin AS BINARY) = CAST(? AS BINARY)) LIMIT ?"
    );
}

#[test]
fn mysql_compares_text_with_its_last_spaces() {
    use v2_sql::Dialect;
    assert_eq!(
        MySql.differs("c", "?", Kind::Text),
        "CAST(c AS BINARY) <> CAST(? AS BINARY)"
    );
    assert_eq!(
        MySql.in_rows("c", "t", "FROM x", Kind::Text),
        "(c, CAST(c AS BINARY)) IN (SELECT t, CAST(t AS BINARY) FROM x)"
    );
    assert!(MySql.in_list("c", "?", Kind::Text).contains("AND CAST(c AS BINARY) IN (SELECT CAST("));
    // Other kinds have no spaces.
    assert_eq!(MySql.in_rows("c", "t", "FROM x", Kind::Int), "c IN (SELECT t FROM x)");
    assert_eq!(MySql.differs("c", "?", Kind::Int), "c <> ?");
}

#[test]
fn a_search_under_not_leaves_empty_values_out() {
    let mut catalog = catalog();
    catalog.models[0].fields[2].searchable = true;
    catalog.models[0].fields[2].nullable = true;
    let op = search_of(Filter::Not(Box::new(Filter::Search { field: FieldId(2), slot: Slot(0) })));
    assert_eq!(
        scripted(&catalog, &op, &MySql).steps[0].sql,
        format!(
            "SELECT \"s1\".\"id\" FROM \"tasks\" AS \"s1\" WHERE NOT (MATCH (\"s1\".\"k\") AGAINST \
             ({WORDS} IN BOOLEAN MODE) > IF(\"s1\".\"k\" IS NULL, NULL, 0)) LIMIT ?"
        )
    );
    assert!(scripted(&catalog, &op, &Sqlite).steps[0].sql.contains("NOT (vector2_search(\"s1\".\"k\", ?) = 1)"));
}

#[test]
fn a_searchable_column_gets_an_index_and_ignores_case_only_there() {
    let mut catalog = catalog();
    catalog.models[0].fields[2].searchable = true;
    let made = v2_sql::create(&catalog, &MySql).expect("create");
    let sql = &made[0].sql;
    assert!(sql.contains("\"k\" TEXT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci NOT NULL"));
    assert!(sql.contains("FULLTEXT INDEX \"tasks_k_search\" (\"k\")"));
    assert!(sql.ends_with(") ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin"));
}

#[test]
fn links_in_a_circle_are_made_on_sqlite_only() {
    let mut catalog = catalog();
    let link = |model| Some(Reference { model, on_delete: OnDelete::Restrict });
    catalog.models[0].fields[5].refers = link(owner());
    catalog.models[1].fields[2].refers = link(task());
    assert!(v2_sql::create(&catalog, &Sqlite).is_ok());
    assert!(v2_sql::create(&catalog, &MySql).expect_err("refused").contains("form a circle"));
}

/// Rows of tasks under `inner`, with the tenant in slot 0 and the limit after.
fn under(inner: Filter, limit: u16) -> Op {
    Op::Select {
        model: task(),
        fields: vec![FieldId(0)],
        filter: Filter::All(vec![eq(1, 0), inner]),
        order: vec![],
        limit: Slot(limit),
        lock: false,
    }
}

fn same(sign: Sign) -> Filter {
    Filter::Same { field: FieldId(3), sign, slot: Slot(1) }
}

fn not(inner: Filter) -> Filter {
    Filter::Not(Box::new(inner))
}

#[test]
fn under_one_not_an_empty_value_asks_for_the_filled_or_the_empty_rows() {
    let equal = "NOT (CASE WHEN ? IS NULL THEN \"s1\".\"val\" IS NULL ELSE \"s1\".\"val\" = ? END)";
    let differs = "NOT (CASE WHEN ? IS NULL THEN \"s1\".\"val\" IS NOT NULL ELSE \"s1\".\"val\" <> ? END)";
    for (sign, wanted) in [(Sign::Equal, equal), (Sign::NotEqual, differs)] {
        let op = under(not(same(sign)), 2);
        assert!(lite(&op).steps[0].sql.contains(wanted), "{}", lite(&op).steps[0].sql);
        assert!(my(&op).steps[0].sql.contains(wanted), "{}", my(&op).steps[0].sql);
    }
}

#[test]
fn two_nots_keep_the_plain_condition() {
    let op = under(not(not(same(Sign::Equal))), 2);
    assert!(!lite(&op).steps[0].sql.contains("CASE WHEN"));
    assert!(!my(&op).steps[0].sql.contains("CASE WHEN"));
}

#[test]
fn not_in_the_rows_of_another_read_leaves_empty_values_out() {
    let rows = Filter::InRows {
        field: FieldId(3),
        model: task(),
        take: FieldId(3),
        filter: Box::new(Filter::All(vec![eq(1, 0)])),
    };
    let negated = lite(&under(not(rows.clone()), 1)).steps[0].sql.clone();
    assert!(negated.contains("AND \"s2\".\"val\" IS NOT NULL"), "{negated}");
    let plain = lite(&under(rows, 1)).steps[0].sql.clone();
    assert!(!plain.contains("IS NOT NULL"), "{plain}");
}
