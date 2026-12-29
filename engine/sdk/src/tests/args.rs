use v2_abi::REFUSED;

use crate::args::Args;
use crate::arena::Arena;
use crate::value::Val;

fn sample() -> Arena {
    let value = Val::List(vec![
        Val::Text("a".to_owned()),
        Val::Int(3),
        Val::Bool(false),
        Val::Bytes(vec![1]),
        Val::List(vec![Val::Float(1.5)]),
    ]);
    Arena::new(&value).unwrap()
}

#[test]
fn typed_helpers_read_each_kind() {
    let arena = sample();
    let args = Args::from_cell(arena.root()).unwrap();
    assert_eq!(args.len(), 5);
    assert_eq!(args.text(0).unwrap(), "a");
    assert_eq!(args.int(1).unwrap(), 3);
    assert!(!args.bool(2).unwrap());
    assert_eq!(args.bytes(3).unwrap(), &[1]);
    assert_eq!(args.list(4).unwrap().float(0).unwrap(), 1.5);
    assert_eq!(args.float(1).unwrap(), 3.0);
}

#[test]
fn a_wrong_type_is_refused_with_the_index() {
    let arena = sample();
    let args = Args::from_cell(arena.root()).unwrap();
    let error = args.int(0).unwrap_err();
    assert_eq!(error.status(), REFUSED);
    assert_eq!(error.message(), "argument 0 must be a whole number");
}

#[test]
fn a_missing_argument_is_refused() {
    let arena = sample();
    let args = Args::from_cell(arena.root()).unwrap();
    assert!(args.is_null(9));
    assert!(args.text(9).is_err());
    assert_eq!(args.text(9).unwrap_err().message(), "argument 9 is missing");
}

#[test]
fn arguments_must_be_one_list() {
    let arena = Arena::new(&Val::Int(1)).unwrap();
    assert!(Args::from_cell(arena.root()).is_err());
}

#[test]
fn a_copy_of_the_arguments_keeps_their_values() {
    let arena = sample();
    let args = Args::from_cell(arena.root()).unwrap();
    let copy = Val::from_cell(arena.root());
    assert_eq!(args.to_val(), copy);
}
