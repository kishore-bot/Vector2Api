//! Tests for the third review: the refusal codes, exact decimal and UUID
//! comparison, the named faults with the host log, the end while a statement
//! runs, and the opaque page cursor. Written only; they run after all coding.

mod common;

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use common::*;
use v2_db::cursor;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::driver::Fault;
use v2_db::failure::{Failure, Mark};
use v2_db::gate;
use v2_db::model::{FieldId, Kind, ModelId, Unique};
use v2_db::plan::{Answer, Cond, Order, Plan, Refusal, Sign, Step, StepId, Test, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_sdk::Level;

fn text(value: &str) -> Datum {
    Datum::Text(Arc::from(value))
}

/// The refusal code and message of a failed call.
fn refused_with(result: Result<Out, Failure>) -> (String, String) {
    match result {
        // The fields that it names are no part of the code and the text.
        Err(Failure::Marked(inner, _)) => refused_with(Err(*inner)),
        Err(Failure::Refused(Refusal { code, message })) => (code.into(), message.into()),
        _ => panic!("a refusal was expected"),
    }
}

// ---- item 1: a fault that is not ready is E_UNAVAILABLE

#[test]
fn unavailable_contended_and_too_slow_all_answer_e_unavailable() {
    for fault in [
        Fault::Unavailable("pool".into()),
        Fault::Contended("lock".into()),
        Fault::TooSlow,
    ] {
        let (code, _) = Failure::fault_answer(&fault);
        assert_eq!(code, "E_UNAVAILABLE", "for {fault:?}");
    }
}

// ---- C2: exact decimal and UUID comparison

#[test]
fn decimals_compare_by_value_not_by_text() {
    let equal = gate::compare(&text("1.0"), &text("1"), Sign::Equal, Some(Kind::Decimal));
    assert_eq!(equal.ok(), Some(true), "1.0 is 1");
    let int_equal = gate::compare(&Datum::Int(1), &text("1.00"), Sign::Equal, Some(Kind::Decimal));
    assert_eq!(int_equal.ok(), Some(true), "an int 1 is 1.00");
    let bigger = gate::compare(&text("10"), &text("9.5"), Sign::Greater, Some(Kind::Decimal));
    assert_eq!(bigger.ok(), Some(true), "10 is greater than 9.5, not smaller as text");
}

#[test]
fn uuids_compare_without_case() {
    let upper = "0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0";
    let lower = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    let same = gate::compare(&text(upper), &text(lower), Sign::Equal, Some(Kind::Uuid));
    assert_eq!(same.ok(), Some(true), "the same UUID in two cases is equal");
}

#[test]
fn comparing_kinds_that_do_not_mix_is_refused_at_startup() {
    let test = Test::Compare {
        left: Value::Const(text("a")),
        sign: Sign::Equal,
        right: Value::Const(Datum::Int(1)),
    };
    let check = Step::Check {
        test,
        error: Refusal {
            code: "E_VALIDATION".into(),
            message: "no".into(),
        },
    };
    let fake = Fake::default();
    let refused = open(fake, &[quiet("bad", vec![check])]);
    assert!(refused.is_err(), "text and int cannot be compared");
}

// ---- C5: named faults, and the database text only in the host log

#[test]
fn a_missing_row_is_named_by_its_model() {
    let fake = Fake::default();
    let plans = [quiet("get", vec![Step::Get { wheres: Vec::new(), model: ModelId(0), key: arg(0), lock: false }])];
    let db = open(fake.clone(), &plans).expect("opens");
    fake.fail_next(Fault::Missing { field: "id".into() });
    let (code, message) = refused_with(run(&db, 0, Some(1), &[Datum::Int(1)]));
    assert_eq!(code, "E_NOT_FOUND");
    assert_eq!(message, "Task not found");
}

#[test]
fn a_missing_link_is_named_by_its_field() {
    let fake = Fake::default();
    let set = vec![(FieldId(5), arg(1))];
    let plans = [quiet("save", vec![Step::Save { wheres: Vec::new(), model: ModelId(0), key: arg(0), set, version: None }])];
    let db = open(fake.clone(), &plans).expect("opens");
    fake.fail_next_update(Fault::Missing { field: "project_id".into() });
    let (code, message) = refused_with(run(&db, 0, Some(1), &[Datum::Int(1), Datum::Int(9)]));
    assert_eq!(code, "E_NOT_FOUND");
    assert_eq!(message, "project_id not found");
}

#[test]
fn a_taken_value_is_named_by_its_fields_and_logged() {
    let fake = Fake::default();
    fake.reads(1);
    let mut cat = catalog();
    cat.models[0].unique.push(Unique { fields: vec![FieldId(2)], across_tenants: false });
    let set = vec![(FieldId(2), arg(1))];
    let plans = [quiet("save", vec![Step::Save { wheres: Vec::new(), model: ModelId(0), key: arg(0), set, version: None }])];
    let mut db = Db::new(fake.clone(), NoPause, cat, &plans, Limits::default()).expect("opens");
    let lines = Arc::new(Mutex::new(Vec::<(Level, String)>::new()));
    let sink = lines.clone();
    db.set_log(Arc::new(move |level: Level, line: &str| {
        if let Ok(mut all) = sink.lock() {
            all.push((level, line.to_string()));
        }
    }));
    fake.fail_next_update(Fault::Taken { rule: "tasks_tenant_id_title_key".into() });
    let failed = run(&db, 0, Some(1), &[Datum::Int(1), text("dup")]);
    // The field of the rule, without the tenant.
    let Err(Failure::Marked(_, marks)) = &failed else { panic!("the field is named: {failed:?}") };
    assert_eq!(marks.as_slice(), [Mark { field: "title".into(), rule: "unique" }]);
    let (code, message) = refused_with(failed);
    assert_eq!(code, "E_CONFLICT");
    assert_eq!(message, "title is taken");
    let logged = std::mem::take(&mut *lines.lock().expect("the log"));
    let [(level, line)] = logged.as_slice() else { panic!("one line: {logged:?}") };
    assert!(line.contains("tasks_tenant_id_title_key"), "the database text goes to the host log: {line}");
    assert_eq!(*level, Level::Info, "a taken value is no trouble of the database");
    assert!(!message.contains("_key"), "the client never sees the rule name");
    fake.fail_next_update(Fault::Broken("disk full".into()));
    assert!(run(&db, 0, Some(1), &[Datum::Int(1), text("dup")]).is_err());
    let logged = std::mem::take(&mut *lines.lock().expect("the log"));
    assert!(matches!(logged.as_slice(), [(Level::Error, line)] if line.contains("disk full")), "{logged:?}");
}

#[test]
fn a_broken_link_never_shows_the_name_of_the_constraint() {
    let fake = Fake::default();
    let set = vec![(FieldId(5), arg(1))];
    let plans = [quiet("save", vec![Step::Save { wheres: Vec::new(), model: ModelId(0), key: arg(0), set, version: None }])];
    let db = open(fake.clone(), &plans).expect("opens");
    for (rule, shown) in [
        ("tasks_project_id_fkey", "project_id not found"),
        ("something_else", "a row that this one points to was not found"),
    ] {
        fake.fail_next_update(Fault::Missing { field: rule.into() });
        let (code, message) = refused_with(run(&db, 0, Some(1), &[Datum::Int(1), Datum::Int(9)]));
        assert_eq!((code.as_str(), message.as_str()), ("E_NOT_FOUND", shown));
    }
}

// ---- item 5: end while a statement runs is marked, the statement's rollback follows

#[test]
fn an_end_while_busy_is_marked_and_rolled_back_after_the_statement() {
    let fake = Fake::default();
    fake.reads(1);
    let plans = [quiet("get", vec![Step::Get { wheres: Vec::new(), model: ModelId(0), key: arg(0), lock: false }])];
    let db = open(fake.clone(), &plans).expect("opens");
    let id = block_on(db.begin(true)).expect("begins");
    fake.hold_statements();
    let mut running = pin!(db.run(0, Some(id), Some(Datum::Int(1)), 1_000, &[Datum::Int(1)], true));
    assert!(poll_once(running.as_mut()).is_pending(), "the statement waits once");
    assert!(block_on(db.end(id, false)).is_ok(), "an end while busy is accepted");
    let out = loop {
        if let Poll::Ready(out) = poll_once(running.as_mut()) {
            break out;
        }
    };
    assert!(out.is_ok(), "the statement itself still answers");
    assert_eq!(fake.rollbacks(), 1, "the marked transaction is rolled back");
    assert_eq!(fake.commits(), 0, "nothing is committed");
    assert_eq!(db.open_transactions(), 0, "the number is not put back");
    assert!(!db.is_open(id));
}

#[test]
fn a_commit_while_busy_is_an_error_and_rolls_back() {
    let fake = Fake::default();
    fake.reads(1);
    let plans = [quiet("get", vec![Step::Get { wheres: Vec::new(), model: ModelId(0), key: arg(0), lock: false }])];
    let db = open(fake.clone(), &plans).expect("opens");
    let id = block_on(db.begin(true)).expect("begins");
    fake.hold_statements();
    let mut running = pin!(db.run(0, Some(id), Some(Datum::Int(1)), 1_000, &[Datum::Int(1)], true));
    assert!(poll_once(running.as_mut()).is_pending(), "the statement waits once");
    let ended = block_on(db.end(id, true));
    assert!(matches!(ended, Err(Failure::Fault(Fault::Broken(_)))), "commit while busy is an error");
    loop {
        if poll_once(running.as_mut()).is_ready() {
            break;
        }
    }
    assert_eq!(fake.rollbacks(), 1, "the transaction is rolled back");
    assert_eq!(fake.commits(), 0, "nothing is committed");
    assert_eq!(db.open_transactions(), 0);
}

// ---- C6: the page cursor is opaque text, read back by the kinds of its fields

fn page_plan(order: Vec<Order>) -> Plan {
    let step = Step::Page {
        model: ModelId(0),
        wheres: Vec::<Cond>::new(),
        order,
        size: Value::Const(Datum::Int(2)),
        cursor: arg(0),
    };
    let answer = Answer::Page {
        step: StepId(0),
        fields: vec![("id".into(), FieldId(0)), ("title".into(), FieldId(2))],
    };
    plan("page", vec![step], answer)
}

/// The text of `"next"` in a page answer.
fn next_of(json: &[u8]) -> String {
    let body = String::from_utf8_lossy(json).into_owned();
    let start = body.find("\"next\":\"").expect("a text cursor") + "\"next\":\"".len();
    let rest = &body[start..];
    rest[..rest.find('"').expect("the cursor ends")].to_string()
}

fn decoded(next: &str) -> String {
    let bytes = cursor::decode(next).expect("the cursor is base64url");
    String::from_utf8(bytes).expect("the cursor is JSON text")
}

#[test]
fn a_page_cursor_round_trips_into_the_next_page() {
    let fake = Fake::default();
    fake.reads(3);
    let db = open(fake.clone(), &[page_plan(vec![Order { field: FieldId(0), down: false }])]).expect("opens");
    let Ok(Out::Json(first)) = run(&db, 0, Some(1), &[Datum::Null]) else {
        panic!("a page answer");
    };
    let next = next_of(&first);
    assert_eq!(decoded(&next), "[1]", "the order value of the last row shown");
    let second = run(&db, 0, Some(1), &[text(&next)]);
    assert!(second.is_ok(), "the next page takes the cursor back");
}

#[test]
fn an_invalid_page_cursor_is_a_validation_refusal() {
    let fake = Fake::default();
    fake.reads(3);
    let db = open(fake.clone(), &[page_plan(vec![Order { field: FieldId(0), down: false }])]).expect("opens");
    let (code, _) = refused_with(run(&db, 0, Some(1), &[text("!!!")]));
    assert_eq!(code, "E_VALIDATION");
}

#[test]
fn the_key_is_appended_to_the_cursor_when_the_order_lacks_it() {
    let fake = Fake::default();
    fake.reads(3);
    let db = open(fake.clone(), &[page_plan(vec![Order { field: FieldId(2), down: false }])]).expect("opens");
    let Ok(Out::Json(first)) = run(&db, 0, Some(1), &[Datum::Null]) else {
        panic!("a page answer");
    };
    assert_eq!(decoded(&next_of(&first)), "[1,1]", "the title, then the key last");
}
