use v2_abi::OK;

use crate::arena::Arena;
use crate::value::Val;

#[test]
fn round_trip_keeps_every_kind() {
    let value = Val::List(vec![
        Val::Null,
        Val::Bool(true),
        Val::Int(-7),
        Val::Float(2.5),
        Val::Text("héllo".to_owned()),
        Val::Bytes(vec![0, 255]),
        Val::List(Vec::new()),
    ]);
    let arena = Arena::new(&value).unwrap();
    assert_eq!(Val::from_cell(arena.root()), value);
}

#[test]
fn nested_lists_and_empty_text_read_back() {
    let value = Val::List(vec![
        Val::Text(String::new()),
        Val::List(vec![Val::List(vec![Val::Int(1)]), Val::Null]),
    ]);
    let arena = Arena::new(&value).unwrap();
    assert_eq!(Val::from_cell(arena.root()), value);
}

#[test]
fn a_single_scalar_is_a_valid_root() {
    let arena = Arena::new(&Val::Text("one cell".to_owned())).unwrap();
    assert_eq!(Val::from_cell(arena.root()), Val::Text("one cell".to_owned()));
}

#[test]
fn block_becomes_an_answer_with_the_status() {
    let arena = Arena::new(&Val::List(vec![Val::Int(3)])).unwrap();
    let answer = arena.into_answer(OK);
    assert_eq!(answer.status, OK);
    assert_eq!(answer.shape(), v2_abi::shape::CELL);
    drop(answer);
}
