//! Bytes fields: the limit in the catalog, at startup and at run time, and the
//! JSON of an answer.

mod common;

use common::*;
use v2_db::check_catalog::check;
use v2_db::datum::Datum;
use v2_db::fill;
use v2_db::model::{Catalog, FieldId, Kind, Model, Unique};
use v2_db::op::Slot;
use v2_db::program::Check;

fn catalog_of(max_bytes: u32) -> Catalog {
    let mut blob = field("data", Kind::Bytes);
    blob.max_bytes = max_bytes;
    Catalog {
        models: vec![Model {
            name: "File".into(),
            table: "files".into(),
            fields: vec![field("id", Kind::Int), blob],
            key: FieldId(0),
            tenant: None,
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }],
    }
}

#[test]
fn bytes_need_a_limit_and_are_never_unique_or_indexed() {
    assert!(check(&catalog_of(16)).is_ok());
    assert!(check(&catalog_of(0)).is_err());
    assert!(check(&catalog_of(u32::MAX)).is_err());
    let mut unique = catalog_of(16);
    unique.models[0].unique.push(Unique { fields: vec![FieldId(1)], across_tenants: false });
    assert!(check(&unique).is_err());
    let mut index = catalog_of(16);
    index.models[0].index.push(vec![FieldId(1)]);
    assert!(check(&index).is_err());
}

#[test]
fn a_value_over_the_limit_is_refused_alone_and_in_a_list() {
    let checks = [Check::Bytes(Slot(0), 2)];
    let short = Datum::Bytes(vec![1, 2].into());
    let long = Datum::Bytes(vec![1, 2, 3].into());
    assert!(fill::check(&checks, std::slice::from_ref(&short)).is_ok());
    assert!(fill::check(&checks, std::slice::from_ref(&long)).is_err());
    assert!(fill::check(&checks, &[Datum::List(vec![short, long].into())]).is_err());
}

#[test]
fn an_answer_holds_bytes_as_base64url() {
    let mut out = Vec::new();
    v2_db::json::datum(&Datum::Bytes(vec![0xfb, 0xff].into()), &mut out).unwrap();
    assert_eq!(out, b"\"-_8\"");
}
