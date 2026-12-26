use std::any::Any;

use v2_abi::{Answer, OK, PANICKED, REFUSED, Value};

use crate::answer;
use crate::error::Error;
use crate::reply::Reply;
use crate::value::Val;

#[test]
fn bytes_answer_gives_back_the_bytes() {
    let answer = answer::bytes(vec![1, 2, 3]);
    assert_eq!(answer.status, OK);
    assert_eq!(answer.bytes(), &[1, 2, 3]);
}

#[test]
fn static_bytes_answer_is_not_copied() {
    static TEXT: &[u8] = b"static";
    let answer = answer::static_bytes(TEXT);
    assert_eq!(answer.bytes(), b"static");
    drop(answer);
}

#[test]
fn value_reply_reads_back_as_a_cell() {
    let answer = Reply::Value(Val::Int(5)).into_answer();
    assert!(matches!(answer.cell(), Value::Int(5)));
}

#[test]
fn error_answer_keeps_status_and_texts() {
    let answer: Answer = Error::refused("bad_value", "must be a whole number").into_answer();
    assert_eq!(answer.status, REFUSED);
    assert!(matches!(answer.cell(), Value::List(items) if items.len() == 2));
}

#[cfg(feature = "async")]
#[test]
fn error_read_back_from_an_answer() {
    let answer = Error::refused("bad_value", "must be a whole number").into_answer();
    let back = Error::from_answer(&answer);
    assert_eq!(back.status(), REFUSED);
    assert_eq!(back.code(), "bad_value");
    assert_eq!(back.message(), "must be a whole number");
}

#[test]
fn panic_text_is_kept_in_the_error() {
    let payload: Box<dyn Any + Send> = Box::new("boom");
    let error = Error::panicked(payload.as_ref());
    assert_eq!(error.status(), PANICKED);
    assert!(error.message().contains("boom"));
}
