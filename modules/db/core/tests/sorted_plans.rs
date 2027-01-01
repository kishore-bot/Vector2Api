//! `Sorted()` in compiled plans: every write of the text writes its sort key in
//! the same statement, and what cannot is refused at the start.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use v2_db::op::{Op, Put, Slot};
use v2_db::plan::{Answer, Cond, Math, Order, Sign, Step, StepId, Sum, Value};
use v2_db::retry::NoPause;

const TASK: ModelId = ModelId(0);
const ID: FieldId = FieldId(0);
const TITLE: FieldId = FieldId(1);
const HIDDEN: FieldId = FieldId(2);

fn tasks() -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Task".into(),
            table: "tasks".into(),
            fields: vec![
                field("id", Kind::Int),
                field("title", Kind::Text),
                Field { nullable: true, made: Some(Made::Sorted), ..field("title_sorted1", Kind::Text) },
            ],
            key: ID,
            tenant: None,
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: vec![vec![HIDDEN]],
        }],
    }
}

fn opened(fake: &Fake, step: Step) -> Result<Db<Fake, NoPause>, String> {
    let plans = [quiet("sorted", vec![step])];
    Db::new(fake.clone(), NoPause, tasks(), &plans, Limits::default()).map_err(|error| error.message)
}

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

fn key_of(value: &str) -> Datum {
    text(&v2_db::sorted::key(value).expect("a key"))
}

/// Runs one step and gives the statement that wrote and everything it got.
fn written(step: Step, args: &[Datum]) -> (Op, Vec<Datum>) {
    let fake = Fake::default();
    fake.reads(1);
    let db = opened(&fake, step).expect("compiles");
    block_on(db.run(0, None, None, 0, args, true)).expect("runs");
    let statements = fake.statements();
    let at = statements.iter().position(|op| set_of(op).is_some()).expect("a write");
    (statements[at].clone(), fake.values().swap_remove(at))
}

fn set_of(op: &Op) -> Option<Vec<FieldId>> {
    let of = |set: &[(FieldId, Put)]| set.iter().map(|(field, _)| *field).collect();
    let many = |set: &[(FieldId, Slot)]| set.iter().map(|(field, _)| *field).collect();
    match op {
        Op::Insert { values, .. } => Some(of(values)),
        Op::InsertMany { values, .. } => Some(many(values)),
        Op::Update { set, .. } | Op::Take { set, .. } | Op::Upsert { set, .. } => Some(of(set)),
        Op::UpdateMany { set, .. } => Some(many(set)),
        _ => None,
    }
}

fn holds(values: &[Datum], wanted: &Datum) -> bool {
    values.iter().any(|value| value == wanted || matches!(value, Datum::List(items) if items.contains(wanted)))
}

fn by_id() -> Vec<Cond> {
    vec![Cond::Compare { field: ID, sign: Sign::Equal, value: arg(0) }]
}

#[test]
fn every_write_of_the_text_writes_its_key_in_the_same_statement() {
    let item = |place: u16| Value::Item { path: vec![place] };
    let row = Datum::List(vec![Datum::Int(1), text("Zebra")].into());
    let rows = Datum::List(vec![row].into());
    let one = [Datum::Int(1), text("Zebra")];
    let steps = [
        (Step::Add { model: TASK, values: vec![(ID, arg(0)), (TITLE, arg(1))], each: None }, one.to_vec()),
        (
            Step::Add { model: TASK, values: vec![(ID, item(0)), (TITLE, item(1))], each: Some(arg(0)) },
            vec![rows.clone()],
        ),
        (Step::Change { model: TASK, wheres: by_id(), set: vec![(TITLE, arg(1))] }, one.to_vec()),
        (
            Step::Save { model: TASK, key: arg(0), wheres: Vec::new(), set: vec![(TITLE, arg(1))], version: None },
            one.to_vec(),
        ),
        (
            Step::SetMany { model: TASK, wheres: Vec::new(), each: arg(0), key: item(0), set: vec![(TITLE, item(1))] },
            vec![rows],
        ),
        (
            Step::Take { model: TASK, wheres: Vec::new(), order: Vec::new(), limit: Value::Const(Datum::Int(1)), set: vec![(TITLE, arg(1))] },
            one.to_vec(),
        ),
    ];
    for (step, args) in steps {
        let name = format!("{step:?}");
        let (op, values) = written(step, &args);
        let set = set_of(&op).unwrap_or_default();
        assert!(set.contains(&TITLE) && set.contains(&HIDDEN), "{name}: {op:?}");
        assert!(holds(&values, &key_of("Zebra")), "{name}: {values:?}");
    }
}

#[test]
fn put_writes_the_key_into_the_new_row_and_into_the_row_that_is_there() {
    let put = Step::Put {
        model: TASK,
        values: vec![(ID, arg(0)), (TITLE, arg(1))],
        on: vec![ID],
        set: vec![(TITLE, arg(2))],
    };
    let (op, values) = written(put, &[Datum::Int(1), text("Zebra"), text("apple")]);
    let Op::Upsert { values: new, set, .. } = &op else { panic!("not a put: {op:?}") };
    assert!(new.iter().any(|(field, _)| *field == HIDDEN) && set.iter().any(|(field, _)| *field == HIDDEN), "{op:?}");
    assert!(holds(&values, &key_of("Zebra")) && holds(&values, &key_of("apple")), "{values:?}");
}

#[test]
fn a_value_that_is_not_the_whole_text_is_refused_at_the_start() {
    let joined = Value::Math {
        op: Math::Add,
        left: Box::new(Value::Column(TITLE)),
        right: Box::new(Value::Const(text("!"))),
    };
    for value in [Value::Column(ID), joined] {
        let change = Step::Change { model: TASK, wheres: by_id(), set: vec![(TITLE, value)] };
        let why = opened(&Fake::default(), change).err().unwrap_or_default();
        assert!(why.contains("title is Sorted(): it takes a whole new value"), "{why}");
    }
}

fn ordered() -> Vec<Order> {
    vec![Order { field: TITLE, down: true }]
}

#[test]
fn find_take_and_page_order_by_the_hidden_column() {
    let find = Step::Find { model: TASK, wheres: Vec::new(), order: ordered(), limit: None, lock: false };
    let take = Step::Take {
        model: TASK,
        wheres: Vec::new(),
        order: ordered(),
        limit: Value::Const(Datum::Int(1)),
        set: vec![(TITLE, arg(0))],
    };
    let page = Step::Page {
        model: TASK,
        wheres: Vec::new(),
        order: ordered(),
        size: Value::Const(Datum::Int(2)),
        cursor: Value::Const(Datum::Null),
    };
    for step in [find, take, page] {
        let fake = Fake::default();
        let db = opened(&fake, step).expect("compiles");
        block_on(db.run(0, None, None, 0, &[text("x")], true)).expect("runs");
        let order = fake.statements().into_iter().find_map(|op| match op {
            Op::Select { order, .. } | Op::Take { order, .. } | Op::Page { order, .. } if !order.is_empty() => Some(order),
            _ => None,
        });
        let order = order.expect("an ordered statement");
        assert_eq!((order[0].field, order[0].down), (HIDDEN, true), "{order:?}");
    }
}

#[test]
fn a_page_whose_answer_leaves_the_text_out_is_named_by_the_text() {
    let page = Step::Page {
        model: TASK,
        wheres: Vec::new(),
        order: ordered(),
        size: Value::Const(Datum::Int(2)),
        cursor: arg(0),
    };
    let answer = Answer::Page { step: StepId(0), fields: vec![("id".into(), ID)] };
    let plan = plan("list", vec![page], answer);
    let needed = v2_db::needed::fields(&plan);
    let habits = v2_db::driver::Habits { one_lock: false, loose_links: false };
    let (program, _) = v2_db::compile::compile_linked(
        &tasks(), &plan, &needed, 0, &v2_db::compile::Extras::default(), None, habits,
    )
    .expect("compiles");
    // The cursor is sealed, and what the start says about it names the field of the class.
    let reply = format!("{:?}", program.reply);
    assert!(reply.contains("field: \"title\""), "{reply}");
}

#[test]
fn a_group_cannot_be_ordered_by_a_sorted_text() {
    let grouped = |by: Vec<FieldId>, sums: Vec<(Sum, Option<FieldId>)>| Step::Group {
        model: TASK,
        wheres: Vec::new(),
        by,
        sums,
        order: vec![(0, false)],
        limit: None,
    };
    let least = grouped(Vec::new(), vec![(Sum::Least, Some(TITLE))]);
    for step in [grouped(vec![TITLE], vec![(Sum::Count, None)]), least] {
        let why = opened(&Fake::default(), step).err().unwrap_or_default();
        assert!(why.contains("title is Sorted(): a group cannot be ordered by it"), "{why}");
    }
    assert!(opened(&Fake::default(), grouped(vec![ID], vec![(Sum::Count, None)])).is_ok());
}
