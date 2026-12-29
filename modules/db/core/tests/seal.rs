//! Encrypted fields: a value opens only in its own place, an old key still opens
//! it, and the hash finds it with every key.

use v2_db::datum::Datum;
use v2_db::seal::{Column, Keys};

const ONE: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const TWO: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

fn column(field: &str) -> Column {
    Column { table: "people".into(), field: field.into(), tenant: true, uuid: false }
}

fn text(value: &str) -> Datum {
    Datum::Text(value.into())
}

#[test]
fn a_value_opens_in_its_own_place_only() {
    let keys = Keys::parse(ONE, None).unwrap();
    let (name, tenant, row) = (column("number"), text("a"), Datum::Int(1));
    let sealed = keys.seal(&name, &tenant, &row, &text("secret words")).unwrap();
    assert_ne!(sealed, keys.seal(&name, &tenant, &row, &text("secret words")).unwrap());
    assert_eq!(keys.open(&name, &tenant, &row, &sealed).unwrap(), text("secret words"));
    assert!(keys.open(&name, &text("b"), &row, &sealed).is_err());
    assert!(keys.open(&name, &tenant, &Datum::Int(2), &sealed).is_err());
    assert!(keys.open(&column("other"), &tenant, &row, &sealed).is_err());
    let Err(fault) = keys.open(&name, &tenant, &row, &text("secret words")) else { panic!("plain text opened") };
    assert!(!format!("{fault:?}").contains("secret words"));
}

#[test]
fn an_old_key_opens_and_the_new_one_seals() {
    let old = Keys::parse(ONE, None).unwrap();
    let both = Keys::parse(TWO, Some(ONE)).unwrap();
    let (name, tenant, row) = (column("number"), text("a"), text("row"));
    let sealed = old.seal(&name, &tenant, &row, &text("x")).unwrap();
    let Datum::Text(stored) = &sealed else { panic!("not a text") };
    assert!(old.is_current(stored) && !both.is_current(stored));
    assert_eq!(both.open(&name, &tenant, &row, &sealed).unwrap(), text("x"));
    let hash = old.blind(&name, &tenant, &text("x")).unwrap();
    assert!(both.blind_all(&name, &tenant, &text("x")).unwrap().contains(&hash));
    assert_ne!(hash, old.blind(&name, &text("b"), &text("x")).unwrap());
}

#[test]
fn a_key_that_is_not_32_bytes_is_refused_without_showing_it() {
    let why = Keys::parse("c2hvcnQ=", None).unwrap_err();
    assert!(why.contains("encryption_key") && !why.contains("c2hvcnQ"));
}
