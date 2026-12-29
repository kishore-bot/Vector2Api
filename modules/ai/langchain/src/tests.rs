use v2_sdk::Val;

use crate::service::{Caller, cut};
use crate::tools::named;

fn row(name: &str, read: bool, stream: bool, allow: Option<&str>) -> Val {
    Val::list([
        Val::Int(4),
        Val::from(name),
        Val::from("GET"),
        Val::from("/x"),
        Val::Bool(read),
        Val::Bool(stream),
        Val::Bool(false),
        allow.map_or(Val::Null, Val::from),
        Val::from("Reads."),
        Val::from(r#"{"type":"object"}"#),
        Val::Null,
    ])
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_write_is_only_taken_from_writes_and_only_named_routes_are_tools() {
    let routes = Val::list([row("Orders.get", true, false, None), row("Orders.cancel", false, false, Some("w"))]);
    let tools = named(&routes, &names(&["Orders.get"]), &names(&["Orders.cancel"])).expect("good");
    assert_eq!(tools[0].name, "Orders__get");
    let nobody = Caller { handle: 1, permissions: Vec::new() };
    assert!(nobody.may(&tools[0]) && !nobody.may(&tools[1]));
    assert!(named(&routes, &names(&["Orders.cancel"]), &[]).is_err());
    assert!(named(&routes, &names(&["Orders.drop"]), &[]).is_err());
    assert!(named(&routes, &names(&["Orders.get", "Orders.get"]), &[]).is_err());
    let stream = Val::list([row("A.b", true, true, None)]);
    assert!(named(&stream, &names(&["A.b"]), &[]).is_err());
}

#[test]
fn a_long_answer_is_cut_and_stays_text() {
    let long = "é".repeat(40_000);
    assert_eq!(cut(long.as_bytes()).len(), 64 * 1024);
}

#[test]
fn the_limits_of_the_gateway_hold() {
    let routes = Val::list([row("Orders.get", true, false, None)]);
    assert!(named(&routes, &names(&["Orders.get"; 33]), &[]).is_err());
    let long = format!("Orders.{}", "a".repeat(64));
    let routes = Val::list([row(&long, true, false, None)]);
    assert!(named(&routes, std::slice::from_ref(&long), &[]).is_err());
}
