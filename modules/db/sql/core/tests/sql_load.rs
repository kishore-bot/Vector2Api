//! `load(View, key)`: a rule of `only` on every model of the view stands in the
//! statement that reads that model, beside the tenant and the deleted mark.

mod common;

use common::field;
use v2_db::datum::Datum;
use v2_db::compile::compile_linked;
use v2_db::model::{Catalog, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Op, Slot};
use v2_db::needed::fields;
use v2_db::plan::{Answer, CallerPart, Cond, Plan, Sign, Step, Value};
use v2_db::restrict::restrict;
use v2_db::rules::{Rule, Rules};
use v2_sql::{compile, compile_together, Postgres};

fn model(name: &str) -> Model {
    Model {
        name: name.into(),
        table: format!("{name}_rows").into(),
        fields: vec![
            field("id", Kind::Int, false),
            field("tenant", Kind::Uuid, false),
            field("parent", Kind::Int, false),
            field("deleted_at", Kind::Time, true),
            field("owner", Kind::Text, false),
        ],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: Some(FieldId(3)),
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    }
}

#[test]
fn every_table_of_a_view_has_tenant_deleted_and_only() {
    let catalog = Catalog { models: ["root", "item", "link", "tag"].into_iter().map(model).collect() };
    let mine = || Cond::Compare { field: FieldId(4), sign: Sign::Equal, value: Value::Caller(CallerPart::User) };
    let rules = Rules {
        list: (0..4).map(|id| Rule { name: "Mine".into(), model: ModelId(id), cond: mine(), after: None }).collect(),
        sets: vec![0b1111],
        ..Rules::default()
    };
    let parent = || vec![Cond::Compare { field: FieldId(2), sign: Sign::Equal, value: Value::Arg { arg: 0, path: Vec::new() } }];
    let linked = Cond::InRows { field: FieldId(0), model: ModelId(2), take: FieldId(0), wheres: parent() };
    let find = |model, wheres| Step::Find { model: ModelId(model), wheres, order: Vec::new(), limit: None, lock: false };
    let steps = vec![
        Step::Get { model: ModelId(0), key: Value::Arg { arg: 0, path: Vec::new() }, wheres: Vec::new(), lock: false },
        Step::Find {
            model: ModelId(1),
            wheres: parent(),
            order: Vec::new(),
            limit: Some(Value::Const(Datum::Int(5))),
            lock: false,
        },
        Step::Count { model: ModelId(1), wheres: parent() },
        find(3, vec![linked]),
    ];
    // Nothing is written and nothing waits for an earlier row: one trip.
    let whole = Plan { name: "load".into(), steps: steps.clone(), answer: Answer::Nothing };
    let (program, _) = compile_linked(&catalog, &whole, &fields(&whole), 0, &v2_db::compile::Extras::default(), None, v2_db::driver::Habits::default()).unwrap();
    assert_eq!((program.ops.len(), program.trips.len()), (4, 1), "{:?}", program.trips);
    for (place, step) in steps.into_iter().enumerate() {
        // One step each: a statement of a longer plan shares its values with the others.
        let plan = Plan { name: "load".into(), steps: vec![step], answer: Answer::Nothing };
        let ruled = restrict(&catalog, &plan, &rules, 0b1111, false).unwrap();
        let (program, _) = compile_linked(&catalog, &ruled.plan, &fields(&ruled.plan), 0, &ruled.extras, None, v2_db::driver::Habits::default()).unwrap();
        let sql = compile(&catalog, &program.ops[0], &Postgres).expect("compiles").sql;
        // The last statement reads the tags and, inside, the links.
        let tables = if place == 3 { 2 } else { 1 };
        for needle in ["\"tenant\" = $", "\"deleted_at\" IS NULL", "\"owner\" = $"] {
            assert!(sql.matches(needle).count() >= tables, "{needle} in {sql}");
        }
    }
}

/// The joined form: one `record[]` for each statement, with one numbering.
#[test]
fn the_reads_of_a_view_are_one_statement_of_postgresql() {
    let catalog = Catalog { models: ["root", "item"].into_iter().map(model).collect() };
    let by = |field: u16, slot: u16| Filter::Compare { field: FieldId(field), sign: Sign::Equal, slot: Slot(slot) };
    let select = |filter, limit| Op::Select {
        model: ModelId(1),
        fields: vec![FieldId(0), FieldId(4)],
        filter,
        order: Vec::new(),
        limit: Slot(limit),
        lock: false,
    };
    let ops = [select(by(2, 0), 1), Op::Counts { model: ModelId(1), filter: by(2, 0), marks: vec![Filter::All(Vec::new())] }];
    let (compiled, widths) = compile_together(&catalog, &ops, &Postgres).expect("compiles");
    assert_eq!(widths, vec![2, 1]);
    assert!(compiled.sql.starts_with("SELECT ARRAY(SELECT ROW(\"j0\".*) FROM (SELECT "), "{}", compiled.sql);
    assert!(compiled.sql.contains(") AS \"j0\"), ARRAY(SELECT ROW(\"j1\".*) FROM (SELECT "), "{}", compiled.sql);
    assert_eq!(compiled.binds.len(), 2);
}
