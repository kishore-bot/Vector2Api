//! A plan that only reads several things is one statement, without a
//! transaction, for a database that can; else its trip goes as before.

mod common;

use std::sync::atomic::Ordering;

use common::{Fake, block_on, catalog};
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::model::{FieldId, ModelId};
use v2_db::plan::{Answer, Plan, Step, StepId, Value};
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
