//! Tests for the second review (C1 to C11, the cancellation guards, the refusal
//! codes and the runtime checks). Written only; they run after all coding.

mod common;

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::Fault;
use v2_db::failure::Failure;
use v2_db::model::{FieldId, ModelId};
use v2_db::op::Op;
use v2_db::plan::{Answer, Cond, Order, Sign, Step, Value};
use v2_db::retry::NoPause;

fn fresh_limits(max_open: usize) -> Limits {
    Limits {
        max_open,
        idle: Duration::from_secs(30),
        statement: Duration::from_secs(30),
    }
}

// ---- item 1: a begin dropped while it waits gives its place back

#[test]
fn a_begin_dropped_while_waiting_gives_its_place_back() {
    let fake = Fake::default();
    fake.hold_begins();
    let db = Db::new(fake.clone(), NoPause, catalog(), &[], fresh_limits(1)).expect("opens");
    {
        let mut waiting = pin!(db.begin(true));
        assert!(poll_once(waiting.as_mut()).is_pending(), "the driver should wait once");
        assert_eq!(db.open_transactions(), 1, "the begin holds its place while it waits");
    }
    assert_eq!(db.open_transactions(), 0, "a dropped begin must give its place back");
    // With one place in total, a new begin only works if the place came back.
    let id = block_on(db.begin(true)).expect("the place is free again");
    assert!(id > 0);
}

// ---- item 2: a statement dropped while it runs closes its number

#[test]
fn a_statement_dropped_while_running_closes_its_number() {
    let fake = Fake::default();
    let plans = [quiet("note", vec![Step::Get { model: ModelId(2), key: arg(0), lock: false }])];
    let db = open(fake.clone(), &plans).expect("opens");
    let id = block_on(db.begin(true)).expect("begins");
    fake.hold_statements();
    {
        let mut running = pin!(db.run(0, Some(id), None, 1_000, &[Datum::Int(1)], true));
        assert!(poll_once(running.as_mut()).is_pending(), "the statement should wait once");
    }
    let again = block_on(db.run(0, Some(id), None, 1_000, &[Datum::Int(1)], true));
    assert!(matches!(again, Err(Failure::Fault(Fault::Closed))), "run after the drop: {again:?}");
    let ended = block_on(db.end(id, true));
    assert!(matches!(ended, Err(Failure::Fault(Fault::Closed))), "end after the drop: {ended:?}");
    assert_eq!(db.open_transactions(), 0, "the dropped entry is removed, not left busy");
}

// ---- item 3: the engine's codes and words

#[test]
fn a_missing_tenant_is_refused_with_the_engine_words() {
    let plans = [quiet(
        "list",
        vec![Step::Find {
            model: ModelId(0),
            wheres: Vec::new(),
            order: Vec::new(),
            limit: None,
            lock: false,
        }],
    )];
    let db = open(Fake::default(), &plans).expect("opens");
    match run(&db, 0, None, &[]) {
        Err(Failure::Refused(refusal)) => {
            assert_eq!(&*refusal.code, "E_FORBIDDEN");
            assert_eq!(
                &*refusal.message,
                "this request has no tenant, so the database cannot be used for it"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_fault_gives_an_engine_code_and_never_a_constraint_name() {
    let (code, text) = Failure::fault_answer(&Fault::Taken { rule: "tasks_title_key".into() });
    assert_eq!(code, "E_CONFLICT");
    assert!(!text.contains("tasks_title_key"), "the text must not name the constraint: {text}");
    let (code, text) = Failure::fault_answer(&Fault::Missing { field: "project_id".into() });
    assert_eq!(code, "E_NOT_FOUND");
    assert_eq!(text, "project_id not found");
    let (code, _) = Failure::fault_answer(&Fault::Form("column 3 is text".into()));
    assert_eq!(code, "E_VALIDATION");
    assert!(!Failure::Fault(Fault::Broken("x".into())).shown(), "broken is never shown");
}

#[test]
fn too_many_rows_is_a_validation_refusal() {
    let fake = Fake::default();
    fake.reads(1_001);
    let plans = [quiet(
        "list",
        vec![Step::Find {
            model: ModelId(2),
            wheres: Vec::new(),
            order: Vec::new(),
            limit: None,
            lock: false,
        }],
    )];
    let db = open(fake, &plans).expect("opens");
    match block_on(db.run(0, None, None, 1_000, &[], true)) {
        Err(Failure::Refused(refusal)) => assert_eq!(&*refusal.code, "E_VALIDATION"),
        other => panic!("expected the cap refusal, got {other:?}"),
    }
}

// ---- item 5 and C7: values checked after their trip fills them

#[test]
fn a_text_for_a_time_column_is_refused_before_any_write() {
    let plans = [quiet(
        "save",
        vec![Step::Save {
            model: ModelId(0),
            key: arg(0),
            set: vec![(FieldId(7), arg(1))],
            version: None,
        }],
    )];
    let fake = Fake::default();
    let db = open(fake.clone(), &plans).expect("opens");
    let out = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Int(1), Datum::Text("soon".into())], true));
    assert!(matches!(out, Err(Failure::Fault(Fault::Form(_)))), "got {out:?}");
    assert!(
        fake.statements().iter().all(|op| !matches!(op, Op::Update { .. })),
        "no update may run after a bad value"
    );
}

#[test]
fn a_limit_out_of_range_is_refused_as_validation() {
    let plans = [quiet(
        "list",
        vec![Step::Find {
            model: ModelId(0),
            wheres: Vec::new(),
            order: Vec::new(),
            limit: Some(arg(0)),
            lock: false,
        }],
    )];
    let db = open(Fake::default(), &plans).expect("opens");
    match block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Int(0)], true)) {
        Err(Failure::Refused(refusal)) => {
            assert_eq!(&*refusal.code, "E_VALIDATION");
            assert!(refusal.message.contains("limit"), "message: {}", refusal.message);
        }
        other => panic!("expected a range refusal, got {other:?}"),
    }
}

// ---- C1: a nullable field matches an empty value with an empty field

#[test]
fn an_equal_on_a_nullable_field_uses_the_null_safe_filter() {
    let fake = Fake::default();
    let plans = [quiet(
        "find",
        vec![Step::Find {
            model: ModelId(0),
            wheres: vec![Cond::Compare {
                field: FieldId(3),
                sign: Sign::Equal,
                value: arg(0),
            }],
            order: Vec::new(),
            limit: None,
            lock: false,
        }],
    )];
    let db = open(fake.clone(), &plans).expect("opens");
    let _ = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Null], true));
    let text = format!("{:?}", fake.statements());
    assert!(text.contains("Same {"), "a nullable Equal must use Filter::Same: {text}");
}

// ---- C3: a link is set only from a plain value

#[test]
fn a_link_set_from_a_column_is_refused_at_startup() {
    let plan = quiet(
        "change",
        vec![Step::Change {
            model: ModelId(0),
            wheres: Vec::new(),
            set: vec![(FieldId(5), Value::Column(FieldId(2)))],
        }],
    );
    assert!(open(Fake::default(), &[plan]).is_err(), "a column into a link must be refused");
}

#[test]
fn a_link_set_from_an_argument_is_accepted() {
    let plan = quiet(
        "change",
        vec![Step::Change {
            model: ModelId(0),
            wheres: Vec::new(),
            set: vec![(FieldId(5), arg(0))],
        }],
    );
    assert!(open(Fake::default(), &[plan]).is_ok());
}

// ---- C4: a count after a lock does not join the count before it

#[test]
fn a_count_after_a_lock_is_its_own_statement() {
    let fake = Fake::default();
    let plans = [quiet(
        "counts",
        vec![
            Step::Count { model: ModelId(0), wheres: Vec::new() },
            Step::Find {
                model: ModelId(0),
                wheres: Vec::new(),
                order: vec![Order { field: FieldId(0), down: false }],
                limit: Some(Value::Const(Datum::Int(5))),
                lock: true,
            },
            Step::Count { model: ModelId(0), wheres: Vec::new() },
        ],
    )];
    let db = open(fake.clone(), &plans).expect("opens");
    let _ = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[], true));
    let counts: Vec<usize> = fake
        .statements()
        .iter()
        .filter_map(|op| match op {
            Op::Counts { marks, .. } => Some(marks.len()),
            _ => None,
        })
        .collect();
    assert_eq!(counts, vec![1, 1], "the second count must not join the first");
}

// ---- C9: encrypted fields are refused when the database opens

#[test]
fn an_encrypted_field_refuses_the_database_at_startup() {
    let err = Db::new(Fake::default(), NoPause, encrypted_catalog(), &[], Limits::default()).err();
    let message = err.map(|error| error.message).unwrap_or_default();
    assert!(message.contains("encrypted fields are not available yet"), "message: {message}");
}

// ---- C10: a change locks its rows before it writes them

#[test]
fn a_change_locks_its_rows_before_the_update() {
    let fake = Fake::default();
    let plans = [quiet(
        "rename",
        vec![Step::Change {
            model: ModelId(0),
            wheres: vec![Cond::Compare {
                field: FieldId(2),
                sign: Sign::Equal,
                value: arg(0),
            }],
            set: vec![(FieldId(2), arg(1))],
        }],
    )];
    let db = open(fake.clone(), &plans).expect("opens");
    let _ = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Text("a".into()), Datum::Text("b".into())], true));
    let ops = fake.statements();
    let lock = ops.iter().position(|op| matches!(op, Op::Lock { .. }));
    let update = ops.iter().position(|op| matches!(op, Op::Update { .. }));
    match (lock, update) {
        (Some(l), Some(u)) => assert!(l < u, "the lock must come before the update"),
        other => panic!("expected a lock and an update, got {other:?}"),
    }
}

// ---- C11: bytes cannot be the answer of a JSON call

#[test]
fn a_bytes_answer_is_refused_at_startup() {
    let bytes = Datum::Bytes(Arc::from(&b"raw"[..]));
    let plan = plan("bytes", Vec::new(), Answer::Value(Value::Const(bytes)));
    assert!(open(Fake::default(), &[plan]).is_err());
}

// ---- C7: a page size out of range is refused

#[test]
fn a_page_size_out_of_range_is_refused() {
    let plans = [quiet(
        "page",
        vec![Step::Page {
            model: ModelId(0),
            wheres: Vec::new(),
            order: vec![Order { field: FieldId(0), down: false }],
            size: arg(0),
            cursor: arg(1),
        }],
    )];
    let db = open(Fake::default(), &plans).expect("opens");
    let out = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Int(5_000), Datum::Null], true));
    match out {
        Err(Failure::Refused(refusal)) => assert_eq!(&*refusal.code, "E_VALIDATION"),
        other => panic!("expected a size refusal, got {other:?}"),
    }
}

// ---- C2 (part): arithmetic on a decimal field is refused at startup

#[test]
fn arithmetic_on_a_decimal_field_is_refused_at_startup() {
    let plan = quiet(
        "add",
        vec![Step::Change {
            model: ModelId(2),
            wheres: Vec::new(),
            set: vec![(
                FieldId(2),
                Value::Math {
                    op: v2_db::plan::Math::Add,
                    left: Box::new(Value::Column(FieldId(2))),
                    right: Box::new(arg(0)),
                },
            )],
        }],
    );
    assert!(open(Fake::default(), &[plan]).is_err(), "decimal arithmetic must be refused");
}
