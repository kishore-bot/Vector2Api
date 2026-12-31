//! Which lazy objects can wait for their first call, and what a call reaches.

use std::collections::HashSet;

use v2_inject::{Late, Plan, SourceId, closure, late};

use crate::world::{App, app, argument, every, want};

fn plan(app: &mut App, units: &[SourceId]) -> Plan {
    app.graph(units, &[], &[]).expect("wired").finish().expect("finished")
}

fn at(plan: &Plan, name: &str) -> usize {
    plan.start.iter().position(|step| step.provider.name == name).expect("made")
}

/// The names of those that wait, and `lazy <- user` of the others.
fn told(plan: &Plan, lazy: &[&str], users: &[&str]) -> (Vec<String>, Vec<String>) {
    let users: HashSet<usize> = users.iter().map(|name| at(plan, name)).collect();
    let Late { waits, early } = late(&plan.start, |one| lazy.contains(&one.name.as_str()), &users);
    let name = |step: usize| plan.start[step].provider.name.clone();
    (
        waits.into_iter().map(name).collect(),
        early.into_iter().map(|(one, by)| format!("{} <- {}", name(one), name(by))).collect(),
    )
}

#[test]
fn a_lazy_object_waits_and_is_filled_after_what_it_needs() {
    let mut app = app();
    let (base, _) = app.class("Base", &[], &[]);
    let (model, _) = app.class("Model", &[], &[argument("base", base)]);
    let (plain, _) = app.class("Plain", &[], &[want("model", model)]);
    let unit = app.unit("Unit", &[want("plain", plain)]);
    let plan = plan(&mut app, &[unit]);
    let told = told(&plan, &["Base", "Model"], &[]);
    assert_eq!(told, (vec!["Base".to_owned(), "Model".to_owned()], vec![]));
    // The unit reaches it through an object that is not lazy.
    assert!(closure(&plan.start, vec![at(&plan, "Unit")]).contains(&at(&plan, "Model")));
}

#[test]
fn what_is_used_at_the_start_cannot_wait() {
    let mut app = app();
    let (deep, _) = app.class("Deep", &[], &[]);
    let (model, _) = app.class("Model", &[], &[want("deep", deep)]);
    let (other, _) = app.class("Other", &[], &[]);
    // Its `__init__` gets the model, and may call it.
    let (taker, _) = app.class("Taker", &[], &[argument("model", model)]);
    // It has a start hook, which may use what it holds.
    let (warm, _) = app.class("Warm", &[], &[want("other", other)]);
    let unit = app.unit("Unit", &[want("taker", taker), want("warm", warm)]);
    let plan = plan(&mut app, &[unit]);
    let (waits, early) = told(&plan, &["Deep", "Model", "Other"], &["Warm"]);
    assert_eq!(waits, Vec::<String>::new());
    assert_eq!(early, ["Deep <- Taker", "Model <- Taker", "Other <- Warm"]);
}

#[test]
fn a_list_and_a_contract_only_hold() {
    let mut app = app();
    let base = app.ty("Base", &[]);
    app.class("One", &[base], &[]);
    let (service, source) = app.class("Service", &[], &[]);
    app.feature(source, 1);
    let contract = app.contract("Offer", 1, service);
    let unit = app.unit("Unit", &[every("all", base), want("offer", contract)]);
    let plan = plan(&mut app, &[unit]);
    let (mut waits, early) = told(&plan, &["One", "Service"], &[]);
    waits.sort();
    assert_eq!((waits, early), (vec!["One".to_owned(), "Service".to_owned()], vec![]));
    let reached = closure(&plan.start, vec![at(&plan, "Unit")]);
    assert!(reached.contains(&at(&plan, "Service")) && reached.contains(&at(&plan, "One")));
}

#[test]
fn a_lazy_object_with_a_start_hook_waits_with_all_it_holds() {
    let mut app = app();
    let (deep, _) = app.class("Deep", &[], &[]);
    let (model, _) = app.class("Model", &[], &[want("deep", deep)]);
    let unit = app.unit("Unit", &[want("model", model)]);
    let plan = plan(&mut app, &[unit]);
    let (waits, early) = told(&plan, &["Deep", "Model"], &["Model"]);
    assert_eq!((waits.len(), early.len()), (2, 0), "{waits:?} {early:?}");
}
