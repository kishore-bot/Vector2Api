//! What a writing function sends: the statements of each trip, on a fake that can
//! lock while it reads, as PostgreSQL and MySQL can.

mod common;

use std::sync::atomic::Ordering;

use common::*;
use v2_db::datum::Datum;
use v2_db::model::{FieldId, ModelId};
use v2_db::op::Op;
use v2_db::plan::{Cond, Sign, Step, StepId, Value};

const TASK: ModelId = ModelId(0);
const PROJECT: ModelId = ModelId(1);

fn get(model: ModelId, key: Value, lock: bool) -> Step {
    Step::Get { model, key, wheres: Vec::new(), lock }
}

/// The statements that one run of the steps sends, by their kind.
fn run(steps: Vec<Step>) -> Vec<String> {
    let fake = Fake::default();
    fake.locks_while_reading();
    fake.reads(1);
    let db = open(fake.clone(), &[quiet("p", steps)]).expect("opens");
    block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Int(7), Datum::Text("t".into())], true))
        .expect("runs");
    assert_eq!(fake.commits(), 1, "a lock is taken in a transaction");
    fake.trips()
        .iter()
        .map(|trip| {
            let kinds: Vec<&str> = trip
                .iter()
                .map(|op| match op {
                    Op::Lock { .. } => "lock",
                    Op::Select { lock: true, .. } => "select-lock",
                    Op::Select { .. } => "select",
                    Op::Update { .. } => "update",
                    Op::Insert { .. } => "insert",
                    Op::Counts { .. } => "count",
                    _ => "other",
                })
                .collect();
            kinds.join("+")
        })
        .collect()
}

#[test]
fn a_locking_get_is_one_statement() {
    let of_task = Value::Row { step: StepId(0), field: FieldId(5) };
    let sent = run(vec![get(TASK, arg(0), false), get(PROJECT, of_task, true), get(TASK, arg(0), true)]);
    assert_eq!(sent, ["select", "select-lock", "select-lock"]);
}

#[test]
fn a_plan_that_only_locks_runs_in_a_transaction() {
    assert_eq!(run(vec![get(TASK, arg(0), true)]), ["select-lock"]);
}

#[test]
fn the_same_row_is_locked_once() {
    assert_eq!(run(vec![get(TASK, arg(0), true), get(TASK, arg(0), true)]), ["select-lock", "select"]);
}

#[test]
fn a_condition_with_a_subquery_keeps_the_lock_apart() {
    let inside = Cond::InRows { field: FieldId(5), model: PROJECT, take: FieldId(0), wheres: Vec::new() };
    let step = Step::Get { model: TASK, key: arg(0), wheres: vec![inside], lock: true };
    assert_eq!(run(vec![step]), ["lock+select"]);
    let title = Cond::Compare { field: FieldId(2), sign: Sign::Equal, value: arg(1) };
    let step = Step::Get { model: TASK, key: arg(0), wheres: vec![title], lock: true };
    assert_eq!(run(vec![step]), ["select-lock"]);
}

fn set_title(task: Value) -> Step {
    let same = Cond::Compare { field: FieldId(0), sign: Sign::Equal, value: task };
    Step::Change { model: TASK, wheres: vec![same], set: vec![(FieldId(2), arg(1))] }
}

fn note() -> Step {
    Step::Add { model: ModelId(2), values: vec![(FieldId(1), arg(1)), (FieldId(2), Value::Const(Datum::Int(1)))], each: None }
}

fn notes() -> Step {
    Step::Find { model: ModelId(2), wheres: Vec::new(), order: Vec::new(), limit: None, lock: false }
}

/// A change, its log row and the task with its parts, as the `rewrite` of a todo app.
fn rewrite() -> Vec<Step> {
    let count = Step::Count { model: ModelId(2), wheres: Vec::new() };
    vec![set_title(arg(0)), note(), get(TASK, arg(0), false), notes(), count]
}

#[test]
fn the_writes_and_the_reads_behind_them_go_in_one_trip() {
    assert_eq!(run(rewrite()), ["lock+update+insert+select+select+count"]);
}

#[test]
fn the_reads_behind_the_writes_are_one_statement() {
    let fake = Fake::default();
    fake.reads(1);
    fake.0.join.store(true, Ordering::SeqCst);
    let db = open(fake.clone(), &[quiet("p", rewrite())]).expect("opens");
    let args = [Datum::Int(7), Datum::Text("t".into())];
    block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &args, true)).expect("runs");
    // Lock, update, insert and ONE statement for the three reads, in one trip.
    assert_eq!(*fake.0.sent.lock().expect("sent"), [4]);
    assert_eq!(fake.0.parts.load(Ordering::SeqCst), 3);
    assert_eq!(fake.0.joined.load(Ordering::SeqCst), 1, "its answer is split once");
    assert_eq!(fake.commits(), 1);
}

#[test]
fn a_check_of_a_written_row_comes_before_the_reads() {
    // A save without a version says with its update whether the row was there.
    let save = Step::Save { model: TASK, key: arg(0), wheres: Vec::new(), set: vec![(FieldId(2), arg(1))], version: None };
    assert_eq!(run(vec![save, get(TASK, arg(0), false), notes()]), ["update", "select+select"]);
}
