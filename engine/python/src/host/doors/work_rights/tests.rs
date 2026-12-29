use std::time::Duration;

use v2_security::Roles;

use super::*;

fn text(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.into()).collect()
}

fn who(table: Option<&AccessTable>, stored: &[&str], today: Direct) -> Option<Verified> {
    identity_of(table, "acme", "ann", text(stored), false, today).ok()
}

fn names(run: &Verified) -> Vec<&str> {
    run.permissions().collect()
}

fn staff() -> AccessTable {
    let table = AccessTable::default();
    let mut roles = Roles::default();
    roles.name("staff", &text(&["orders:read", "orders:write"]));
    table.replace(roles, None);
    table
}

#[test]
fn a_run_of_a_limited_credential_is_limited_with_and_without_roles() {
    let table = AccessTable::default();
    table.replace(Roles::default(), None);
    for roles in [None, Some(&table)] {
        let run = identity_of(roles, "acme", "ann", text(&["a"]), true, Direct::NotAsked);
        let run = run.expect("known");
        assert!(run.limited());
        assert_eq!(run.identity.cap().map(<[String]>::len), Some(run.identity.counted().len()));
    }
}

#[test]
fn a_run_with_roles_claims_nothing_and_loses_a_role_that_was_taken_away() {
    let table = AccessTable::default();
    let mut roles = Roles::default();
    roles.stored();
    roles.name("staff", &text(&["orders:read"]));
    table.replace(roles, None);
    let run = who(Some(&table), &["staff", "orders:read"], Direct::NotAsked).expect("known");
    assert!(run.identity.from_work() && run.identity.claims().is_empty());
    // Ann holds no stored role any more, so neither the name nor its permission stays.
    assert_eq!(run.identity.cap(), Some(&text(&[])[..]));
    assert!(!who(None, &["a"], Direct::NotAsked).expect("no roles").identity.from_work());
}

#[test]
fn work_never_gets_more_than_today_and_than_was_stored() {
    let table = AccessTable::default();
    let stored = ["orders:read"];
    assert!(who(Some(&table), &stored, Direct::NotAsked).is_none(), "a table never loaded");
    let table = staff();
    let stored = ["staff", "orders:read", "orders:refund"];
    let run = who(Some(&table), &stored, Direct::NotAsked).expect("known");
    assert_eq!(names(&run), ["staff", "orders:read"]);
    // Capped to that, and still a full account.
    assert!(!run.limited());
    assert_eq!(run.identity.cap(), Some(&text(&["staff", "orders:read"])[..]));
    table.replace(Roles::default(), Some(Duration::ZERO));
    for today in [Direct::NotAsked, Direct::Today(text(&["orders:read"]))] {
        assert!(who(Some(&table), &["orders:read"], today).is_none(), "a table too old");
    }
}

#[test]
fn a_direct_permission_counts_only_while_the_account_has_it() {
    let stored = ["a", "b"];
    let run = who(None, &stored, Direct::Today(text(&["b", "c"]))).expect("no roles");
    assert_eq!(names(&run), ["b"]);
    assert!(who(None, &stored, Direct::Today(Vec::new())).is_some_and(|run| names(&run).is_empty()));
    let table = staff();
    let stored = ["staff", "orders:read", "a", "b"];
    let run = who(Some(&table), &stored, Direct::Today(text(&["staff", "b"]))).expect("known");
    assert_eq!(names(&run), ["staff", "orders:read", "b"]);
    // The role was taken from the account: its name in the job gives nothing.
    let run = who(Some(&table), &stored, Direct::Today(text(&["b"]))).expect("known");
    assert_eq!(names(&run), ["b"]);
    // Switched off.
    assert!(who(Some(&table), &stored, Direct::Today(Vec::new())).is_some_and(|run| names(&run).is_empty()));
    for roles in [None, Some(&table)] {
        assert!(who(roles, &stored, Direct::Gone).is_some_and(|run| names(&run).is_empty()));
    }
}

#[test]
fn an_answer_is_a_list_of_names_or_null() {
    use v2_loader::{Owned, cell_answer};

    let read_of = |value: Owned| read(&cell_answer(v2_abi::OK, value));
    assert_eq!(read_of(Owned::Null), Ok(None));
    assert_eq!(read_of(Owned::List(Vec::new())), Ok(Some(Vec::new())));
    let names = vec![Owned::Text("a:read".into())];
    assert_eq!(read_of(Owned::List(names)), Ok(Some(text(&["a:read"]))));
    for wrong in [
        Owned::Int(1),
        Owned::Text("a".into()),
        Owned::List(vec![Owned::Int(1)]),
        Owned::List(vec![Owned::Text("a b".into())]),
    ] {
        assert_eq!(read_of(wrong), Err(()));
    }
}
