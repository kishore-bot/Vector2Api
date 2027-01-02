//! `replace=[...]` in a test.

use v2_inject::Kind;

use crate::world::{app, every, want};

#[test]
fn a_replacement_takes_the_place_and_the_replaced_one_is_gone() {
    let mut app = app();
    let wire = app.protocol("Wire");
    app.function("live_wire", wire, &[]);
    let fake = app.source("FakeWire", Kind::Class, wire, &[]);
    let unit = app.unit("Sender", &[want("wire", wire), every("all", wire)]);
    assert_eq!(
        app.start_with(&[unit], &[], &[fake]),
        [
            "FakeWire",
            "every Wire(FakeWire)",
            "Sender wire=FakeWire all=every Wire"
        ]
    );
}

#[test]
fn a_class_below_the_replaced_type_gives_that_type() {
    let mut app = app();
    let real = app.ty("Real", &[]);
    let listed = app.source("real", Kind::Function, real, &[]);
    let below = app.ty("FakeReal", &[real]);
    let fake = app.source("FakeReal", Kind::Class, below, &[]);
    let unit = app.unit("Uses", &[want("r", real)]);
    // Listed or marked makes no difference.
    let expected = ["FakeReal", "Uses r=FakeReal"];
    assert_eq!(app.start_with(&[unit], &[listed], &[fake]).len(), 2);
    app.mark("app", listed);
    assert_eq!(app.start_with(&[unit], &[], &[fake]), expected);
}

#[test]
fn a_replacement_that_gives_a_base_class_fits_what_extends_it() {
    let mut app = app();
    let base = app.ty("Store", &[]);
    app.class("DiskStore", &[base], &[]);
    let memory = app.source("memory", Kind::Function, base, &[]);
    let unit = app.unit("Shop", &[want("store", base)]);
    assert_eq!(
        app.start_with(&[unit], &[], &[memory]),
        ["memory", "Shop store=memory"]
    );
}

#[test]
fn a_replacement_counts_in_every_flavor() {
    let mut app = app();
    let store = app.ty("Store", &[]);
    let real = app.function("real_store", store, &[]);
    app.flavors(real, &["release"]);
    let below = app.ty("FakeStore", &[store]);
    let fake = app.source("FakeStore", Kind::Class, below, &[]);
    app.flavors(fake, &["dev"]);
    let unit = app.unit("Shop", &[want("store", store)]);
    for flavor in ["release", "dev", "uat"] {
        app.flavor = flavor.into();
        let start = app.start_with(&[unit], &[], &[fake]);
        assert_eq!(start, ["FakeStore", "Shop store=FakeStore"], "{flavor}");
    }
}

#[test]
fn a_replacement_must_match_exactly_one() {
    let mut app = app();
    let nobody = app.ty("Nobody", &[]);
    let source = app.source("Nobody", Kind::Class, nobody, &[]);
    app.label(source, "nobody");
    let unit = app.unit("Shop", &[]);
    assert_eq!(
        app.error_with(&[unit], &[], &[source]),
        "replace=Nobody matches 0 providers of Nobody named 'nobody'. It must match exactly one. \
         Extend the class it replaces, or say what it gives with @provider(gives=...)."
    );
    let base = app.ty("Base", &[]);
    app.class("A", &[base], &[]);
    app.class("B", &[base], &[]);
    let fake = app.source("fake", Kind::Function, base, &[]);
    let error = app.error_with(&[unit], &[], &[fake]);
    let wanted = "replace=fake matches 2 providers of Base: A at app:2, B at app:3. It must";
    assert!(error.starts_with(wanted), "{error}");
}

#[test]
fn a_replacement_takes_after_the_provider_of_the_flavor_in_use() {
    let mut app = app();
    let base = app.ty("Store", &[]);
    let middle = app.ty("SqlStore", &[base]);
    let release = app.function("release_store", base, &[]);
    app.flavors(release, &["release"]);
    let dev = app.function("dev_store", middle, &[]);
    app.flavors(dev, &["dev"]);
    let below = app.ty("FakeStore", &[middle]);
    let fake = app.source("FakeStore", Kind::Class, below, &[]);
    let unit = app.unit("Shop", &[want("store", middle)]);
    let start = app.start_with(&[unit], &[], &[fake]);
    assert_eq!(start, ["FakeStore", "Shop store=FakeStore"]);
}
