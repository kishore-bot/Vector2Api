//! A rule of `only` reaches the MongoDB statement, also the check of a link that
//! asks rows of another collection.

use v2_db::compile::compile_linked;
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, ModelId, OnDelete, Reference};
use v2_db::needed::fields;
use v2_db::op::Op;
use v2_db::plan::{Answer, CallerPart, Cond, Plan, Sign, Step, Value};
use v2_db::restrict::restrict;
use v2_db::rules::{Rule, Rules};

use super::{catalog, field};

/// `tasks(id, n)`, `members(id, n)` and `notes(id, task -> tasks)`.
fn three() -> Catalog {
    let mut all = catalog();
    let mut members = all.models[0].clone();
    (members.name, members.table) = ("Member".into(), "vector2_test_members".into());
    let mut notes = all.models[0].clone();
    (notes.name, notes.table) = ("Note".into(), "vector2_test_notes".into());
    let mut link: Field = field("task", Kind::Int, false, None::<Made>);
    link.refers = Some(Reference { model: ModelId(0), on_delete: OnDelete::Restrict });
    notes.fields[1] = link;
    all.models.extend([members, notes]);
    all
}

fn op_of(step: Step) -> Op {
    // `tasks.n` is one of the `n` of the members that have the number of the tenant.
    let mine = Cond::Compare { field: FieldId(1), sign: Sign::Equal, value: Value::Caller(CallerPart::Tenant) };
    let cond = Cond::InRows { field: FieldId(1), model: ModelId(1), take: FieldId(1), wheres: vec![mine] };
    let rules = Rules { list: vec![Rule { name: "Mine".into(), model: ModelId(0), cond, after: None }], sets: vec![1], ..Rules::default() };
    let plan = Plan { name: "p".into(), steps: vec![step], answer: Answer::Nothing };
    let ruled = restrict(&three(), &plan, &rules, 1, false).expect("restricted");
    let (program, _) = compile_linked(&three(), &ruled.plan, &fields(&ruled.plan), 0, &ruled.extras, None, v2_db::driver::Habits::default()).expect("compiled");
    program.ops.last().expect("a statement").clone()
}

#[test]
fn a_read_and_a_link_check_ask_the_other_collection() {
    let find = Step::Find { model: ModelId(0), wheres: vec![], order: vec![], limit: None, lock: false };
    let add = Step::Add { model: ModelId(2), values: vec![(FieldId(1), Value::Arg { arg: 0, path: vec![] })], each: None };
    for step in [find, add] {
        let statement = crate::prepare::prepare(&three(), &op_of(step)).expect("prepared");
        assert!(statement.has_subqueries(), "{statement:?}");
    }
}
