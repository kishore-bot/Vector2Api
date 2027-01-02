//! A plan that only reads several things is one statement, without a
//! transaction, for a database that can; else its trip goes as before.

mod common;

use std::sync::atomic::Ordering;

use common::{Fake, block_on, catalog};
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::failure::Failure;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, ModelId};
use v2_db::plan::{Answer, Cond, Plan, Sign, Step, StepId, Value};
use v2_db::retry::NoPause;

/// Two reads of notes; the answer holds the count, so it needs a second trip.
fn plan() -> Plan {
    let model = ModelId(2);
    let find = Step::Find { model, wheres: Vec::new(), order: Vec::new(), limit: None, lock: false };
    let answer = Answer::Object(vec![
        ("rows".into(), Answer::Rows { step: StepId(0), fields: vec![("text".into(), FieldId(1))] }),
        ("count".into(), Answer::Value(Value::Counted(StepId(1)))),
    ]);
    Plan { name: "both".into(), steps: vec![find, Step::Count { model, wheres: Vec::new() }], answer }
}

#[test]
fn reads_are_joined_only_where_the_database_can() {
    for join in [true, false] {
        let fake = Fake::default();
        fake.reads(1);
        fake.cells(Datum::Int(3));
        fake.0.join.store(join, Ordering::SeqCst);
        let db = Db::new(fake.clone(), NoPause, catalog(), &[plan()], Limits::default()).unwrap();
        block_on(db.run(0, None, None, 1_000, &[], true)).unwrap();
        assert_eq!(fake.0.joined.load(Ordering::SeqCst), usize::from(join));
        assert_eq!((fake.begins(), fake.commits()), if join { (0, 0) } else { (1, 1) });
        assert_eq!(fake.statements().len(), 2);
    }
}

/// Counts inside a written-out list of made objects are marks of one statement,
/// and the run costs what the same counts in a flat answer cost.
#[test]
fn counts_in_a_list_of_objects_cost_what_flat_counts_cost() {
    let model = ModelId(2);
    let count = || Step::Count { model, wheres: Vec::new() };
    let number = |at| Answer::Value(Value::Counted(StepId(at)));
    let inner = |at| Answer::Object(vec![("open".into(), number(at))]);
    let flat = Answer::Object(vec![("a".into(), number(0)), ("b".into(), number(1)), ("c".into(), number(2))]);
    let nested = Answer::Object(vec![
        ("total".into(), number(0)),
        ("by".into(), Answer::List(vec![inner(1), inner(2)])),
    ]);
    let cost = [flat, nested].map(|answer| {
        let plan = Plan { name: "counts".into(), steps: vec![count(), count(), count()], answer };
        let fake = Fake::default();
        fake.reads(1);
        fake.cells(Datum::Int(3));
        let db = Db::new(fake.clone(), NoPause, catalog(), &[plan], Limits::default()).unwrap();
        block_on(db.run(0, None, None, 1_000, &[], true)).unwrap();
        (fake.statements().len(), fake.begins(), fake.commits())
    });
    assert_eq!(cost[0], cost[1]);
    assert_eq!(cost[0].0, 1);
}

/// The project, then its tasks with a title: the title is a new value with a check of its own.
fn project_with(title: Datum, rows: usize, join: bool) -> (Result<String, Failure>, Fake) {
    let (task, project) = (ModelId(0), ModelId(1));
    let named = Cond::Compare { field: FieldId(2), sign: Sign::Equal, value: common::arg(1) };
    let steps = vec![
        Step::Get { model: project, key: common::arg(0), wheres: Vec::new(), lock: false },
        Step::Count { model: task, wheres: vec![named] },
    ];
    let answer = Answer::Object(vec![("count".into(), Answer::Value(Value::Counted(StepId(1))))]);
    let fake = Fake::default();
    fake.reads(rows);
    fake.cells(Datum::Int(3));
    fake.0.join.store(join, Ordering::SeqCst);
    let plans = [Plan { name: "named".into(), steps, answer }];
    let db = Db::new(fake.clone(), NoPause, catalog(), &plans, Limits::default()).unwrap();
    let out = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Int(7), title], true));
    (out.map(|out| format!("{out:?}")), fake)
}

fn not_found(answer: &Result<String, Failure>) -> bool {
    matches!(answer, Err(error) if format!("{error:?}").contains("E_NOT_FOUND"))
}

#[test]
fn a_read_with_a_new_value_goes_with_the_read_before_it() {
    let (answer, fake) = project_with(Datum::Text("t".into()), 1, true);
    answer.expect("runs");
    assert_eq!((fake.0.joined.load(Ordering::SeqCst), fake.begins()), (1, 0), "one statement");
    let (answer, fake) = project_with(Datum::Text("t".into()), 1, false);
    answer.expect("runs");
    assert_eq!(*fake.0.sent.lock().expect("sent"), [2], "one trip");
    for join in [true, false] {
        let (missing, _) = project_with(Datum::Text("t".into()), 0, join);
        assert!(not_found(&missing), "{missing:?}");
    }
}

/// A value of the wrong form is told after the row that is not there, as if the reads
/// were sent one after the other, and the read that has the value is never sent.
#[test]
fn a_bad_value_of_a_joined_read_is_told_in_its_turn() {
    for join in [true, false] {
        let (missing, fake) = project_with(Datum::Int(5), 0, join);
        assert!(not_found(&missing), "{missing:?}");
        assert_eq!(fake.statements().len(), 1);
        let (bad, fake) = project_with(Datum::Int(5), 1, join);
        assert!(matches!(bad, Err(Failure::Fault(Fault::Form(_)))), "{bad:?}");
        assert_eq!(fake.statements().len(), 1);
        assert_eq!(fake.0.joined.load(Ordering::SeqCst), 0);
    }
}
