//! A command runs for one statement once, repeats stay a tenth, and both sides
//! mean the same by a contract.

use serde_json::{Value, json};

use crate::compat::check;
use crate::pool::Peer;
use crate::state::{Nonces, Once};
use crate::statement::SKEW_MS;

#[test]
fn a_statement_is_used_once_while_it_could_be_believed() {
    let mut nonces = Nonces::default();
    assert_eq!(nonces.take("a", 10_000, 1_000), Once::First);
    assert_eq!(nonces.take("a", 10_000, 2_000), Once::Again);
    // Still believed with the clocks apart, so still remembered.
    assert_eq!(nonces.take("a", 10_000, 10_000 + SKEW_MS), Once::Again);
}

#[test]
fn repeats_are_a_tenth_of_the_calls() {
    let peer = Peer::new("payments".into(), &["https://127.0.0.1:1".into()]).unwrap();
    let mut repeated = 0;
    while peer.may_repeat() {
        repeated += 1;
    }
    assert_eq!(repeated, 10);
    (0..9).for_each(|_| peer.earn());
    assert!(!peer.may_repeat());
    peer.earn();
    assert!(peer.may_repeat());
}

fn contract(args: Value, answer: Value) -> Value {
    json!({"Payments": {"price": {"writes": false, "args": args, "answer": answer}}})
}

fn object(fields: &[&str], required: &[&str]) -> Value {
    let properties: serde_json::Map<_, _> =
        fields.iter().map(|name| ((*name).to_owned(), json!({"type": "integer"}))).collect();
    json!({"type": "object", "properties": properties, "required": required})
}

fn theirs(access: &str, contracts: Value) -> Value {
    json!({"access": access, "contracts": contracts})
}

#[test]
fn an_optional_argument_more_is_fine_and_a_removed_one_is_named() {
    let mine = contract(object(&["order"], &["order"]), Value::Null);
    let more = contract(object(&["order", "note"], &["order"]), Value::Null);
    assert!(check("Payments", "", &mine, &theirs("", more)).is_ok());
    let gone = contract(object(&[], &[]), Value::Null);
    let why = check("Payments", "", &mine, &theirs("", gone)).unwrap_err();
    assert!(why.contains("price.order"), "{why}");
}

#[test]
fn another_access_is_refused() {
    let mine = contract(object(&[], &[]), Value::Null);
    assert!(check("Payments", "rules", &mine, &theirs("", mine.clone())).is_err());
}
