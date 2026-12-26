//! The objects that installed modules provide.

use crate::world::{app, every, named, want};

#[test]
fn the_only_entry_is_given_with_and_without_its_name() {
    let mut app = app();
    let store = app.ty("Storage", &[]);
    app.offer(store, "logs", true);
    let unit = app.unit("Photos", &[want("files", store), named("logs", store, "logs")]);
    assert_eq!(app.start(&[unit]), ["Modulelogs", "Photos files=Modulelogs logs=Modulelogs"]);
}

#[test]
fn several_entries_without_the_plain_one_need_a_name() {
    let mut app = app();
    let store = app.ty("Storage", &[]);
    app.offer(store, "logs", false);
    app.offer(store, "audit", false);
    let unit = app.unit("Photos", &[want("files", store)]);
    assert!(app.error(&[unit]).contains("Names here: audit, logs"));
}

#[test]
fn a_provider_of_the_app_wins_and_nothing_else_is_made() {
    let mut app = app();
    let store = app.ty("Storage", &[]);
    app.offer(store, "", false);
    app.offer(store, "logs", false);
    app.class("Unused", &[], &[]);
    let (_, own) = app.class("Storage", &[store], &[]);
    let unit = app.unit("Photos", &[want("files", store)]);
    assert_eq!(app.start_with(&[unit], &[own], &[]), ["Storage", "Photos files=Storage"]);
}

#[test]
fn a_replacement_takes_the_place_under_both_names() {
    let mut app = app();
    let store = app.ty("Storage", &[]);
    app.offer(store, "logs", true);
    let fake_ty = app.ty("Fake", &[store]);
    let fake = app.source("Fake", v2_inject::Kind::Class, fake_ty, &[]);
    let unit = app.unit("Photos", &[want("files", store), named("logs", store, "logs")]);
    assert_eq!(app.start_with(&[unit], &[], &[fake]), ["Fake", "Photos files=Fake logs=Fake"]);
}

#[test]
fn a_list_has_every_entry() {
    let mut app = app();
    let store = app.ty("Storage", &[]);
    app.offer(store, "", false);
    app.offer(store, "logs", false);
    let unit = app.unit("Sweep", &[every("all", store)]);
    assert_eq!(app.start(&[unit])[..2], ["Module", "Modulelogs"]);
}
