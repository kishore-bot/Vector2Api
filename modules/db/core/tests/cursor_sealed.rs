//! A page that sorts by a field which its answer leaves out: the cursor is sealed,
//! so the client cannot read the value from it.

mod common;

use common::*;
use v2_db::cursor;
use v2_db::datum::Datum;
use v2_db::db::{Db, Limits};
use v2_db::failure::Failure;
use v2_db::model::{FieldId, ModelId};
use v2_db::plan::{Answer, Order, Plan, Refusal, Step, StepId, Value};
use v2_db::reply::Out;
use v2_db::retry::NoPause;
use v2_db::seal::Keys;

const ONE: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const TWO: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const ID: FieldId = FieldId(0);
const POSITION: FieldId = FieldId(3);

/// A page of tasks in the order of `position`, whose items hold `shown`.
fn page(name: &str, cursor: Value, shown: &[FieldId]) -> Plan {
    let step = Step::Page {
        model: ModelId(0),
        wheres: Vec::new(),
        order: vec![Order { field: POSITION, down: false }],
        size: Value::Const(Datum::Int(2)),
        cursor,
    };
    let fields = shown.iter().map(|field| (format!("f{}", field.0).into(), *field)).collect();
    plan(name, vec![step], Answer::Page { step: StepId(0), fields })
}

fn open_with(plans: &[Plan], keys: Option<(&str, Option<&str>)>) -> Db<Fake, NoPause> {
    let fake = Fake::default();
    fake.reads(3);
    *fake.0.cell.lock().expect("the cell") = Some(Datum::Int(777_777));
    let mut db = Db::new(fake, NoPause, catalog(), plans, Limits::default()).expect("opens");
    if let Some((current, old)) = keys {
        db.set_keys(Keys::parse(current, old).expect("keys"));
    }
    db
}

fn next_of(out: Result<Out, Failure>) -> String {
    let Ok(Out::Json(json)) = out else { panic!("a page answer: {out:?}") };
    let body = String::from_utf8_lossy(&json).into_owned();
    let start = body.find("\"next\":\"").expect("a text cursor") + "\"next\":\"".len();
    let rest = &body[start..];
    rest[..rest.find('"').expect("the cursor ends")].to_string()
}

fn shows_the_value(next: &str) -> bool {
    let bytes = cursor::decode(next).expect("base64url");
    String::from_utf8_lossy(&bytes).contains("777777")
}

fn refused(out: Result<Out, Failure>) {
    match out {
        Err(Failure::Refused(Refusal { code, message })) => {
            assert_eq!((&*code, &*message), ("E_VALIDATION", "the cursor is not one of this list"));
        }
        other => panic!("a refusal was expected: {other:?}"),
    }
}

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

#[test]
fn a_hidden_order_field_does_not_show_in_the_cursor_and_the_next_page_opens() {
    let db = open_with(&[page("list", arg(0), &[ID])], Some((ONE, None)));
    let next = next_of(run(&db, 0, Some(1), &[Datum::Null]));
    assert!(!shows_the_value(&next), "{next}");
    assert!(run(&db, 0, Some(1), &[text(&next)]).is_ok());
    // A fresh nonce each time.
    assert_ne!(next, next_of(run(&db, 0, Some(1), &[Datum::Null])));
}

#[test]
fn a_hidden_key_seals_the_cursor_too_and_a_page_without_a_cursor_argument() {
    let plans = [page("by_key", arg(0), &[POSITION]), page("first", Value::Const(Datum::Null), &[ID])];
    let db = open_with(&plans, Some((ONE, None)));
    assert!(!shows_the_value(&next_of(run(&db, 0, Some(1), &[Datum::Null]))));
    assert!(!shows_the_value(&next_of(run(&db, 1, Some(1), &[]))));
}

#[test]
fn a_page_that_shows_its_order_fields_keeps_the_plain_cursor() {
    for keys in [None, Some((ONE, None))] {
        let db = open_with(&[page("list", arg(0), &[ID, POSITION])], keys);
        let next = next_of(run(&db, 0, Some(1), &[Datum::Null]));
        assert_eq!(cursor::decode(&next).expect("base64url"), b"[777777,777777]");
    }
}

#[test]
fn a_cursor_that_is_not_of_this_list_is_refused_like_a_made_up_one() {
    let plans = [page("list", arg(0), &[ID]), page("other", arg(0), &[ID])];
    let db = open_with(&plans, Some((ONE, None)));
    let next = next_of(run(&db, 0, Some(1), &[Datum::Null]));
    // Another function, another tenant, a changed text, and a plain one that would
    // let a client ask which rows come after a value of its choice.
    refused(run(&db, 1, Some(1), &[text(&next)]));
    refused(run(&db, 0, Some(2), &[text(&next)]));
    let mut changed = next.clone().into_bytes();
    let middle = changed.len() / 2;
    changed[middle] = if changed[middle] == b'A' { b'B' } else { b'A' };
    refused(run(&db, 0, Some(1), &[text(std::str::from_utf8(&changed).expect("ascii"))]));
    let mut plain = Vec::new();
    cursor::encode_into(b"[5,1]", &mut plain);
    refused(run(&db, 0, Some(1), &[text(std::str::from_utf8(&plain).expect("ascii"))]));
    refused(run(&db, 0, Some(1), &[text("")]));
}

#[test]
fn old_keys_still_open_the_cursor() {
    let plans = [page("list", arg(0), &[ID])];
    let next = next_of(run(&open_with(&plans, Some((ONE, None))), 0, Some(1), &[Datum::Null]));
    assert!(run(&open_with(&plans, Some((TWO, Some(ONE)))), 0, Some(1), &[text(&next)]).is_ok());
    refused(run(&open_with(&plans, Some((TWO, None))), 0, Some(1), &[text(&next)]));
}

#[test]
fn without_a_key_a_hidden_field_is_never_written_plain() {
    let db = open_with(&[page("list", arg(0), &[ID])], None);
    assert!(run(&db, 0, Some(1), &[Datum::Null]).is_err());
}

#[test]
fn the_cursor_for_python_is_sealed_too() {
    let db = open_with(&[page("list", arg(0), &[ID])], Some((ONE, None)));
    let out = block_on(db.run(0, None, Some(Datum::Int(1)), 1_000, &[Datum::Null], false));
    let Ok(Out::Cells(Datum::List(parts))) = out else { panic!("cells: {out:?}") };
    let Some(Datum::Text(next)) = parts.get(1) else { panic!("a cursor: {parts:?}") };
    assert!(!shows_the_value(next));
    assert!(run(&db, 0, Some(1), &[text(next)]).is_ok());
}
