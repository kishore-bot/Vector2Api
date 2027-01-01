//! `Sorted()` in compiled plans: every write of the text writes its sort key in
//! the same statement, and what cannot is refused at the start.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId};
use v2_db::op::{Op, Put, Slot};
use v2_db::plan::{Cond, Math, Sign, Step, Value};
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
