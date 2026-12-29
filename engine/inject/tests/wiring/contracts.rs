//! Contracts and the rules between features. A feature is a number here.

use v2_inject::{Role, TypeId};

use crate::world::{App, app, want};

/// A service of a feature, with a contract that it gives.
fn service(app: &mut App, name: &str, feature: u32, wants: &[TypeId]) -> (TypeId, TypeId) {
    let wants: Vec<_> = wants
        .iter()
        .map(|ty| want(&format!("w{ty}"), *ty))
        .collect();
    let (ty, source) = app.class(name, &[], &wants);
    app.role(source, Role::Service);
    app.feature(source, feature);
    let contract = app.contract(&format!("{name}Api"), feature, ty);
    (ty, contract)
}

#[test]
fn a_contract_of_another_feature_is_given_by_its_service() {
    let mut app = app();
    let (_, pay) = service(&mut app, "Pay", 1, &[]);
    let unit = app.unit("Orders", &[want("pay", pay)]);
    app.feature(unit, 0);
    assert_eq!(
        app.start(&[unit]),
        ["Pay", "PayApi(service=Pay)", "Orders pay=PayApi"]
    );
}

#[test]
fn the_own_contract_is_refused() {
    let mut app = app();
    let (_, pay) = service(&mut app, "Pay", 0, &[]);
    let unit = app.unit("Orders", &[want("pay", pay)]);
    app.feature(unit, 0);
    assert!(app.error(&[unit]).contains("of its own feature"));
}

#[test]
fn the_class_of_another_feature_is_refused() {
    let mut app = app();
    let (pay, _) = service(&mut app, "Pay", 1, &[]);
    let unit = app.unit("Orders", &[want("pay", pay)]);
    app.feature(unit, 0);
    assert!(app.error(&[unit]).contains("only through its contract"));
}

#[test]
fn features_in_a_circle_are_told_before_the_objects() {
    let mut app = app();
    let later = app.ty("Later", &[]);
    let back = app.contract("BackApi", 0, later);
    let (_, pay) = service(&mut app, "Pay", 1, &[back]);
    let wants = [want("pay", pay)];
    let source = app.source("Later", v2_inject::Kind::Class, later, &wants);
    app.mark("app", source);
    app.role(source, Role::Service);
    app.feature(source, 0);
    let unit = app.unit("Orders", &[want("back", later)]);
    app.feature(unit, 0);
    assert!(
        app.error(&[unit])
            .starts_with("the features need each other")
    );
}
