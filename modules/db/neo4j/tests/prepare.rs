//! What `prepare` makes and what it refuses. No server is needed.

mod common;

use common::*;
use v2_db::driver::Driver;
use v2_db::model::{Field, FieldId, Kind};
use v2_db::op::{Filter, Op, Put, Slot};
use v2_db::plan::{Order, Sign, Sum};

/// The `Debug` text of the prepared statements, or the words of the refusal.
fn prepared(op: &Op) -> Result<String, String> {
    driver().prepare(&catalog(), op).map(|prepared| format!("{prepared:?}"))
}

fn refused(op: &Op) -> String {
    prepared(op).expect_err("must be refused")
}

#[test]
fn a_value_is_a_parameter_and_a_name_is_quoted() {
    let text = prepared(&names(of_tenant())).expect("prepares");
    assert!(text.contains("MATCH (n:`vt2_projects`) WHERE n.`tenant_id` = $s0_vint"), "{text}");
    assert!(text.contains("LIMIT $s1_vint"), "{text}");
}

#[test]
fn a_name_that_is_not_plain_is_refused() {
    let mut catalog = catalog();
    catalog.models[0].table = "a`b) DETACH DELETE (n".into();
    let error = driver().prepare(&catalog, &names(of_tenant())).expect_err("refused");
    assert!(error.contains("not a plain name"), "{error}");
}

#[test]
fn json_cannot_be_compared() {
    let filter = Filter::Compare { field: META, sign: Sign::Equal, slot: Slot(0) };
    assert!(refused(&names(filter)).contains("JSON"));
}

#[test]
fn a_text_test_and_a_search_need_the_right_field() {
    let contains = Filter::Contains { field: TENANT, slot: Slot(0), fold: false };
    assert!(refused(&names(contains)).contains("not a text field"));
    let search = Filter::Search { field: TENANT, slot: Slot(0) };
    assert!(refused(&names(search)).contains("Searchable()"));
}

#[test]
fn a_search_that_every_row_must_pass_starts_from_the_index() {
    let search = || Filter::Search { field: NAME, slot: Slot(2) };
    let text = prepared(&names(Filter::All(vec![of_tenant(), search()]))).expect("prepares");
    let start = "CALL db.index.fulltext.queryNodes('vt2_projects_name_search', $s2_query) YIELD node AS n \
                 WITH n WHERE n:`vt2_projects` AND ((n.`tenant_id` = $s0_vint))";
    assert!(text.contains(start), "{text}");
    assert!(!text.contains("COLLECT"), "{text}");
}

#[test]
fn a_search_under_or_stays_a_condition() {
    let search = Filter::Search { field: NAME, slot: Slot(2) };
    let either = Filter::Any(vec![search, Filter::Null { field: BUDGET, empty: true }]);
    let text = prepared(&names(either)).expect("prepares");
    assert!(text.contains("MATCH (n:`vt2_projects`) WHERE"), "{text}");
    assert!(text.contains("IN COLLECT { CALL db.index.fulltext.queryNodes"), "{text}");
}

/// The budgets of the tenant's projects, taken from a field that can be empty.
fn of_budgets() -> Filter {
    Filter::InRows { field: BUDGET, model: PROJECTS, take: BUDGET, filter: Box::new(of_tenant()) }
}

#[test]
fn rows_of_another_table_are_an_existence_test() {
    let text = prepared(&names(of_budgets())).expect("prepares");
    let test = "EXISTS { MATCH (v1:`vt2_projects`) WHERE v1.`vector2_sort_budget` = n.`vector2_sort_budget` \
                AND (v1.`tenant_id` = $s0_vint) }";
    assert!(text.contains(test), "{text}");
    assert!(!text.contains("CASE") && !text.contains("COLLECT"), "{text}");
}

#[test]
fn under_not_an_unknown_stays_unknown() {
    let text = prepared(&names(Filter::Not(Box::new(of_budgets())))).expect("prepares");
    assert!(text.contains("NOT (CASE WHEN EXISTS"), "{text}");
    assert!(text.contains("n.`vector2_sort_budget` IS NULL AND EXISTS"), "an empty value: {text}");
    assert!(text.contains("v1.`vector2_sort_budget` IS NOT NULL AND"), "empty ones are left out: {text}");
    let twice = Filter::Not(Box::new(Filter::Not(Box::new(of_budgets()))));
    assert!(!prepared(&names(twice)).expect("prepares").contains("CASE"));
}

#[test]
fn a_decimal_is_compared_by_its_sort_key_and_not_added_up() {
    let filter = Filter::Compare { field: BUDGET, sign: Sign::Greater, slot: Slot(0) };
    let text = prepared(&names(filter)).expect("prepares");
    assert!(text.contains("n.`vector2_sort_budget` > $s0_sort"), "{text}");
    let group = Op::Group {
        model: PROJECTS,
        filter: of_tenant(),
        by: Vec::new(),
        sums: vec![(Sum::Sum, Some(BUDGET))],
        order: Vec::new(),
        limit: Slot(1),
    };
    assert!(refused(&group).contains("cannot add decimals"));
}

#[test]
fn a_page_must_end_in_a_field_that_is_never_empty() {
    let page = |field| Op::Page {
        model: PROJECTS,
        fields: vec![ID],
        filter: of_tenant(),
        order: vec![Order { field, down: false }],
        after: vec![Slot(1)],
        limit: Slot(2),
    };
    assert!(refused(&page(BUDGET)).contains("never empty"));
    prepared(&page(ID)).expect("the key ends a page");
}

#[test]
fn the_key_does_not_change_and_an_update_needs_a_field() {
    let update = |set| Op::Update {
        model: PROJECTS,
        filter: of_tenant(),
        set,
        owned: Vec::new(),
        give: Vec::new(),
    };
    assert!(refused(&update(vec![(ID, Put::Slot(Slot(1)))])).contains("cannot change"));
    assert!(refused(&update(Vec::new())).contains("at least one field"));
}

#[test]
fn a_new_row_needs_every_required_field() {
    let add = Op::Insert {
        model: TASKS,
        values: vec![(TENANT, Put::Slot(Slot(0)))],
        owned: Vec::new(),
        give: vec![ID],
    };
    assert!(refused(&add).contains("gets no value"));
}

#[test]
fn an_add_makes_the_relationship_of_its_link() {
    let add = Op::Insert {
        model: TASKS,
        values: vec![
            (TENANT, Put::Slot(Slot(0))),
            (PROJECT, Put::Slot(Slot(1))),
            (TITLE, Put::Slot(Slot(2))),
        ],
        owned: Vec::new(),
        give: vec![ID],
    };
    let text = prepared(&add).expect("prepares");
    assert!(text.contains(":`PROJECT_ID`"), "{text}");
    assert!(text.contains("on_delete: 'cascade'"), "{text}");
}

#[test]
fn an_empty_argument_under_not_keeps_the_filled_rows() {
    let same = |sign| Filter::Same { field: BUDGET, sign, slot: Slot(0) };
    let plain = prepared(&names(same(Sign::Equal))).expect("prepares");
    let test = "(n.`vector2_sort_budget` = $s0_sort OR ($s0_sort IS NULL AND n.`vector2_sort_budget` IS NULL))";
    assert!(plain.contains(test), "{plain}");
    for (sign, test, empty) in [(Sign::Equal, "=", "IS NULL"), (Sign::NotEqual, "<>", "IS NOT NULL")] {
        let text = prepared(&names(Filter::Not(Box::new(same(sign))))).expect("prepares");
        let case = format!(
            "NOT (CASE WHEN $s0_sort IS NULL THEN n.`vector2_sort_budget` {empty} \
             ELSE n.`vector2_sort_budget` {test} $s0_sort END)"
        );
        assert!(text.contains(&case), "{text}");
    }
}

#[test]
fn a_put_is_a_merge_on_the_unique_rule() {
    let put = Op::Upsert {
        model: PROJECTS,
        values: vec![(TENANT, Put::Slot(Slot(0))), (NAME, Put::Slot(Slot(1)))],
        conflict: vec![TENANT, NAME],
        find: Filter::Compare { field: NAME, sign: Sign::Equal, slot: Slot(1) },
        guard: of_tenant(),
        set: Vec::new(),
        owned: Vec::new(),
        give: vec![ID],
    };
    let text = prepared(&put).expect("prepares");
    assert!(text.contains("MERGE (n:`vt2_projects` {`tenant_id`: $s0"), "{text}");
    assert!(text.contains("ON CREATE SET n = $props, n.`vector2_new` = true"), "{text}");
    assert!(text.contains("n.`vector2_new` IS NOT NULL AS new REMOVE n.`vector2_new`"), "{text}");
    assert!(text.contains("false AS c1"), "a row that was there: {text}");
    assert!(text.contains("new AS c1"), "the answer of the MERGE: {text}");
}

#[test]
fn the_database_clock_is_written_and_compared_as_the_stored_text() {
    let mut catalog = catalog();
    let due = v2_db::model::FieldId(5);
    catalog.models[0].fields.push(Field { nullable: true, ..field("due", Kind::Time) });
    let update = Op::Update {
        model: PROJECTS,
        filter: Filter::Clock { field: due, sign: Sign::Less, plus: None },
        set: vec![(due, Put::Clock(Some(Slot(1))))],
        owned: Vec::new(),
        give: Vec::new(),
    };
    let text = format!("{:?}", driver().prepare(&catalog, &update).expect("prepares"));
    assert!(text.contains("n.`due` < [t IN [datetime.statement('UTC')]"), "{text}");
    assert!(text.contains("duration({seconds: $s1"), "{text}");
    assert!(text.contains("right('000000' + toString(t.microsecond), 6) + '+00:00'"), "{text}");
}

#[test]
fn fixed_sql_is_refused_and_names_postgres() {
    let op = Op::Fixed { sql: "SELECT 1".into(), params: Vec::new(), columns: 1, writes: false };
    assert!(refused(&op).contains("PostgreSQL only"));
}

#[test]
fn a_sum_of_an_int_field_takes_no_number_with_a_point() {
    let mut catalog = catalog();
    let (count, ratio) = (FieldId(5), FieldId(6));
    catalog.models[0].fields.extend([field("count", Kind::Int), field("ratio", Kind::Float)]);
    let sum = |of: FieldId| Put::Math {
        op: v2_db::plan::Math::Add,
        left: Box::new(Put::Column(of)),
        right: Box::new(Put::Slot(Slot(1))),
    };
    let update = |to: FieldId, of: FieldId| Op::Update {
        model: PROJECTS,
        filter: of_tenant(),
        set: vec![(to, sum(of))],
        owned: Vec::new(),
        give: Vec::new(),
    };
    let driver = driver();
    let refused = driver.prepare(&catalog, &update(count, ratio)).expect_err("a float into an int");
    assert!(refused.contains("count") && refused.contains("ratio"), "{refused}");
    for (to, of) in [(count, count), (ratio, count), (ratio, ratio)] {
        driver.prepare(&catalog, &update(to, of)).expect("the kinds fit");
    }
}
