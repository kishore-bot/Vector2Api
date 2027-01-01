//! One test per rule of stage3.md that the database core must never lose.
//! Written only; the tests run after all coding is done.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::failure::Failure;
use v2_db::model::{FieldId, ModelId};
use v2_db::op::{Filter, Op, Put};
use v2_db::plan::{Cond, Plan, Refusal, Sign, Step, Test, Value};

fn ops_of(plan: &Plan) -> Vec<Op> {
    let cat = catalog();
    let needed = v2_db::needed::fields(plan);
    let (program, _) = v2_db::compile::compile(&cat, plan, &needed, 0).expect("the plan compiles");
    program.ops
}

fn get(model: u16, key: Value, lock: bool) -> Step {
    Step::Get { wheres: Vec::new(),
        model: ModelId(model),
        key,
        lock,
    }
}

fn add_note(text: Value) -> Step {
    Step::Add {
        model: ModelId(2),
        values: vec![(FieldId(1), text), (FieldId(2), Value::Const(Datum::Text("1".into())))],
        each: None,
    }
}

fn add_task(title: Value, secret: Value, project: Value) -> Step {
    Step::Add {
        model: ModelId(0),
        values: vec![(FieldId(2), title), (FieldId(4), secret), (FieldId(5), project)],
        each: None,
    }
}

fn find_tasks(limit: Option<Value>) -> Step {
    Step::Find {
        model: ModelId(0),
        wheres: Vec::new(),
        order: Vec::new(),
        limit,
        lock: false,
    }
}

fn is_refusal(out: &Result<v2_db::reply::Out, Failure>, code: &str) -> bool {
    matches!(out, Err(Failure::Refused(Refusal { code: found, .. })) if &**found == code)
}

#[test]
fn a_read_carries_the_tenant_and_the_deleted_rule() {
    let fake = Fake::default();
    fake.reads(1);
    let db = open(fake.clone(), &[quiet("Tasks.get", vec![get(0, arg(0), false)])]).expect("opens");
    assert!(run(&db, 0, Some(7), &[Datum::Int(5)]).is_ok());
    let statements = fake.statements();
    let Op::Select { filter, lock, .. } = &statements[0] else {
        panic!("a get is one select, got {statements:?}");
    };
    assert!(!lock);
    assert!(has_equal(filter, FieldId(1)), "tenant condition missing: {filter:?}");
    assert!(has_not_deleted(filter, FieldId(7)), "deleted rule missing: {filter:?}");
}

#[test]
fn a_tenant_call_without_a_tenant_is_refused_before_any_statement() {
    let fake = Fake::default();
    let db = open(fake.clone(), &[quiet("Tasks.get", vec![get(0, arg(0), false)])]).expect("opens");
    let out = run(&db, 0, None, &[Datum::Int(5)]);
    assert!(is_refusal(&out, "E_FORBIDDEN"), "expected E_FORBIDDEN, got {out:?}");
    assert!(fake.statements().is_empty());
}

#[test]
fn an_add_fills_the_tenant_and_the_owned_link_keeps_the_tenant() {
    let ops = ops_of(&quiet("Tasks.add", vec![add_task(arg(0), arg(1), arg(2))]));
    let Op::Insert { values, owned, .. } = &ops[0] else {
        panic!("an add is one insert, got {ops:?}");
    };
    assert!(
        values
            .iter()
            .any(|(field, put)| *field == FieldId(1) && matches!(put, Put::Slot(_))),
        "the tenant is not filled: {values:?}"
    );
    let link = owned
        .iter()
        .find(|item| item.field == FieldId(5))
        .expect("the project link has an owned rule");
    assert_eq!(link.model, ModelId(1));
    assert!(has_equal(&link.filter, FieldId(1)), "owned rule lacks the tenant: {:?}", link.filter);
}

#[test]
fn a_plan_that_sets_the_tenant_is_refused_at_startup() {
    let plan = quiet(
        "Tasks.bad",
        vec![Step::Add {
            model: ModelId(0),
            values: vec![
                (FieldId(1), arg(0)),
                (FieldId(2), arg(1)),
                (FieldId(4), arg(2)),
                (FieldId(5), arg(3)),
            ],
            each: None,
        }],
    );
    let err = open(Fake::default(), &[plan]).err().expect("refused");
    assert!(err.message.contains("tenant"), "the message says what to do: {err}");
}

#[test]
fn a_column_outside_a_change_is_refused() {
    let plan = quiet(
        "Tasks.count",
        vec![Step::Count {
            model: ModelId(0),
            wheres: vec![Cond::Compare {
                field: FieldId(2),
                sign: Sign::Equal,
                value: Value::Column(FieldId(2)),
            }],
        }],
    );
    assert!(open(Fake::default(), &[plan]).is_err());
}

#[test]
fn an_item_outside_each_is_refused() {
    let plan = quiet(
        "Tasks.add",
        vec![Step::Add {
            model: ModelId(2),
            // Both fields, so nothing is missing: only the item is wrong.
            values: vec![(FieldId(1), Value::Item { path: Vec::new() }), (FieldId(2), Value::Const(Datum::Text("1".into())))],
            each: None,
        }],
    );
    let refused = open(Fake::default(), &[plan]).err().expect("refused");
    assert!(refused.message.contains("Item is only for each="), "{}", refused.message);
}

#[test]
fn an_optional_under_any_is_refused() {
    let plan = quiet(
        "Tasks.count",
        vec![Step::Count {
            model: ModelId(0),
            wheres: vec![Cond::Any(vec![Cond::Given {
                value: arg(0),
                part: Box::new(Cond::Compare {
                    field: FieldId(2),
                    sign: Sign::Equal,
                    value: arg(1),
                }),
            }])],
        }],
    );
    assert!(open(Fake::default(), &[plan]).is_err());
}

#[test]
fn an_encrypted_field_is_not_compared() {
    let plan = quiet(
        "Tasks.count",
        vec![Step::Count {
            model: ModelId(0),
            wheres: vec![Cond::Compare {
                field: FieldId(4),
                sign: Sign::Equal,
                value: arg(0),
            }],
        }],
    );
    let err = v2_db::check_plan::check(&encrypted_catalog(), &plan).expect_err("refused");
    assert!(err.message.contains("encrypted"), "message: {err}");
}

#[test]
fn a_step_reads_only_earlier_steps() {
    let plan = quiet("Tasks.later", vec![get(0, step_row(3), false)]);
    assert!(open(Fake::default(), &[plan]).is_err());
}

#[test]
fn a_change_can_not_set_the_tenant() {
    let plan = quiet(
        "Tasks.change",
        vec![Step::Change {
            model: ModelId(0),
            wheres: Vec::new(),
            set: vec![(FieldId(1), arg(0))],
        }],
    );
    assert!(open(Fake::default(), &[plan]).is_err());
}

#[test]
fn counts_over_the_same_rows_are_one_statement() {
    let plan = quiet(
        "Tasks.counts",
        vec![
            Step::Count {
                model: ModelId(0),
                wheres: vec![Cond::Compare {
                    field: FieldId(2),
                    sign: Sign::Equal,
                    value: arg(0),
                }],
            },
            Step::Count {
                model: ModelId(0),
                wheres: Vec::new(),
            },
        ],
    );
    let ops = ops_of(&plan);
    let counts: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::Counts { .. })).collect();
    assert_eq!(counts.len(), 1, "two counts make one statement: {ops:?}");
    let Op::Counts { marks, .. } = counts[0] else {
        panic!("a count");
    };
    assert_eq!(marks.len(), 2);
}

#[test]
fn a_write_between_counts_splits_them() {
    let plan = quiet(
        "Tasks.counts",
        vec![
            Step::Count {
                model: ModelId(0),
                wheres: Vec::new(),
            },
            Step::Remove {
                model: ModelId(0),
                wheres: Vec::new(),
            },
            Step::Count {
                model: ModelId(0),
                wheres: Vec::new(),
            },
        ],
    );
    let ops = ops_of(&plan);
    let counts = ops.iter().filter(|op| matches!(op, Op::Counts { .. })).count();
    assert_eq!(counts, 2, "a count after a write is its own statement");
}

/// A write to another model counts too: it can remove rows of this one by a link, and
/// a condition can look into it.
#[test]
fn a_write_to_another_model_between_counts_splits_them() {
    let count = || Step::Count { model: ModelId(0), wheres: Vec::new() };
    let plan = quiet("Tasks.counts", vec![count(), Step::Remove { model: ModelId(1), wheres: Vec::new() }, count(), count()]);
    let ops = ops_of(&plan);
    let counts: Vec<usize> = ops
        .iter()
        .filter_map(|op| match op {
            Op::Counts { marks, .. } => Some(marks.len()),
            _ => None,
        })
        .collect();
    assert_eq!(counts, [1, 2], "one before the write, and the two after it together");
}

#[test]
fn a_repeated_lock_of_the_same_row_is_one_lock() {
    let plan = quiet("Tasks.locks", vec![get(0, arg(0), true), get(0, arg(0), true)]);
    let ops = ops_of(&plan);
    let locks = ops.iter().filter(|op| matches!(op, Op::Lock { .. })).count();
    let selects = ops.iter().filter(|op| matches!(op, Op::Select { .. })).count();
    assert_eq!(locks, 1, "the second lock is dropped: {ops:?}");
    assert_eq!(selects, 2, "the lock and each read are separate statements");
}

#[test]
fn a_save_with_a_version_checks_the_row_before_it_writes() {
    let plan = quiet(
        "Tasks.save",
        vec![Step::Save { wheres: Vec::new(),
            model: ModelId(0),
            key: arg(0),
            set: vec![(FieldId(2), arg(1))],
            version: Some(arg(2)),
        }],
    );
    let ops = ops_of(&plan);
    assert!(matches!(ops[0], Op::Lock { .. }), "lock first: {ops:?}");
    let Op::Counts { marks, .. } = &ops[1] else {
        panic!("a count of the row and its version second: {ops:?}");
    };
    assert_eq!(marks.len(), 2);
    assert!(matches!(ops[2], Op::Update { .. }), "the update comes last: {ops:?}");
}

#[test]
fn a_missing_row_is_not_found() {
    let fake = Fake::default();
    let db = open(fake.clone(), &[quiet("Tasks.get", vec![get(0, arg(0), false)])]).expect("opens");
    match run(&db, 0, Some(7), &[Datum::Int(5)]) {
        Err(Failure::Refused(refusal)) if refusal.code.as_ref() == "E_NOT_FOUND" => {}
        other => panic!("expected not found, got {other:?}"),
    }
}

#[test]
fn a_read_without_a_limit_stops_at_the_cap_with_an_error() {
    let fake = Fake::default();
    fake.reads(1_001);
    let db = open(fake, &[quiet("Tasks.find", vec![find_tasks(None)])]).expect("opens");
    let out = run(&db, 0, Some(7), &[]);
    assert!(is_refusal(&out, "E_VALIDATION"), "expected the cap error (E_VALIDATION), got {out:?}");
}

#[test]
fn a_failed_check_stops_before_the_write_after_it() {
    let fake = Fake::default();
    let plan = quiet(
        "Notes.checked",
        vec![
            Step::Check {
                test: Test::Compare {
                    left: arg(0),
                    sign: Sign::Equal,
                    right: Value::Const(Datum::Int(1)),
                },
                error: Refusal {
                    code: "bad".into(),
                    message: "not one".into(),
                },
            },
            add_note(arg(1)),
        ],
    );
    let db = open(fake.clone(), &[plan]).expect("opens");
    let out = run(&db, 0, None, &[Datum::Int(2), Datum::Text("x".into())]);
    assert!(is_refusal(&out, "bad"), "the check refuses: {out:?}");
    assert!(fake.statements().is_empty(), "no write ran after the failed check");
}

#[test]
fn a_passing_check_lets_the_write_go_on() {
    let fake = Fake::default();
    let plan = quiet(
        "Notes.checked",
        vec![
            Step::Check {
                test: Test::Compare {
                    left: arg(0),
                    sign: Sign::Equal,
                    right: Value::Const(Datum::Int(1)),
                },
                error: Refusal {
                    code: "bad".into(),
                    message: "not one".into(),
                },
            },
            add_note(arg(1)),
        ],
    );
    let db = open(fake.clone(), &[plan]).expect("opens");
    let out = run(&db, 0, None, &[Datum::Int(1), Datum::Text("x".into())]);
    assert!(out.is_ok(), "the check passes and the write runs: {out:?}");
    assert_eq!(fake.commits(), 1);
}

#[test]
fn contended_runs_are_tried_again_at_most_three_times() {
    let fake = Fake::default();
    fake.contended(2);
    let db = open(fake.clone(), &[quiet("Notes.add", vec![add_note(arg(0))])]).expect("opens");
    let out = run(&db, 0, None, &[Datum::Text("x".into())]);
    assert!(out.is_ok(), "the third run works: {out:?}");
    assert_eq!(fake.begins(), 3);
}

#[test]
fn contended_after_three_runs_is_an_error() {
    let fake = Fake::default();
    fake.contended(9);
    let db = open(fake.clone(), &[quiet("Notes.add", vec![add_note(arg(0))])]).expect("opens");
    match run(&db, 0, None, &[Datum::Text("x".into())]) {
        Err(Failure::Fault(Fault::Contended(_))) => {}
        other => panic!("expected contended, got {other:?}"),
    }
    assert_eq!(fake.begins(), 3);
    assert_eq!(fake.rollbacks(), 3, "each failed try is rolled back");
}

#[test]
fn a_closed_transaction_refuses_statements() {
    let db = open(Fake::default(), &[quiet("Notes.add", vec![add_note(arg(0))])]).expect("opens");
    let id = block_on(db.begin(true)).expect("begins");
    block_on(db.end(id, true)).expect("ends");
    let out = block_on(db.run(0, Some(id), None, 1, &[Datum::Text("x".into())], true));
    assert!(matches!(out, Err(Failure::Fault(Fault::Closed))), "got {out:?}");
}

#[test]
fn a_commit_after_a_failed_statement_is_a_fault() {
    let fake = Fake::default();
    fake.fail_next(Fault::Taken {
        rule: "notes.text".into(),
    });
    let db = open(fake.clone(), &[quiet("Notes.add", vec![add_note(arg(0))])]).expect("opens");
    let id = block_on(db.begin(true)).expect("begins");
    let failed = block_on(db.run(0, Some(id), None, 1, &[Datum::Text("x".into())], true));
    assert!(matches!(failed, Err(Failure::Fault(Fault::Taken { .. }))), "got {failed:?}");
    assert!(block_on(db.end(id, true)).is_err(), "commit after the failure is refused");
    assert_eq!(fake.rollbacks(), 1);
}

#[test]
fn a_read_only_transaction_refuses_writes() {
    let db = open(Fake::default(), &[quiet("Notes.add", vec![add_note(arg(0))])]).expect("opens");
    let id = block_on(db.begin(false)).expect("begins");
    let out = block_on(db.run(0, Some(id), None, 1, &[Datum::Text("x".into())], true));
    assert!(matches!(out, Err(Failure::Fault(Fault::Form(_)))), "got {out:?}");
}

#[test]
fn an_unknown_plan_is_a_broken_call() {
    let db = open(Fake::default(), &[]).expect("opens");
    assert!(matches!(run(&db, 9, None, &[]), Err(Failure::Fault(Fault::Broken(_)))));
}

#[test]
fn an_optional_argument_that_is_none_leaves_its_condition_out() {
    let fake = Fake::default();
    let plan = quiet(
        "Tasks.find",
        vec![Step::Find {
            model: ModelId(0),
            wheres: vec![Cond::Given {
                value: arg(0),
                part: Box::new(Cond::Compare {
                    field: FieldId(2),
                    sign: Sign::Equal,
                    value: arg(1),
                }),
            }],
            order: Vec::new(),
            limit: Some(Value::Const(Datum::Int(10))),
            lock: false,
        }],
    );
    let db = open(fake.clone(), &[plan]).expect("opens");
    let _ = run(&db, 0, Some(7), &[Datum::Null, Datum::Text("x".into())]);
    let _ = run(&db, 0, Some(7), &[Datum::Text("a".into()), Datum::Text("x".into())]);
    let statements = fake.statements();
    let [first, second] = statements.as_slice() else {
        panic!("two finds, got {statements:?}");
    };
    let (Op::Select { filter: without, .. }, Op::Select { filter: with, .. }) = (first, second) else {
        panic!("two selects, got {statements:?}");
    };
    assert!(!has_equal(without, FieldId(2)), "None leaves the condition out");
    assert!(has_equal(with, FieldId(2)), "a value keeps it");
}

#[test]
fn a_read_on_a_tenant_model_is_never_an_empty_list_of_rules() {
    let ops = ops_of(&quiet("Tasks.find", vec![find_tasks(None)]));
    let Op::Select { filter, .. } = &ops[0] else {
        panic!("a select, got {ops:?}");
    };
    match filter {
        Filter::All(items) => assert!(items.len() >= 2, "tenant and deleted rules: {items:?}"),
        other => panic!("expected all, got {other:?}"),
    }
}
