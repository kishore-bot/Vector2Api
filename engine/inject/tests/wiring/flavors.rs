//! `@provider(flavor=...)`, and which types a client may never send.

use v2_inject::{Kind, SourceId, TypeId};

use crate::world::{App, app, every, want};

/// A gateway for dev, another for release, and a unit that needs one.
fn pay() -> (App, TypeId, SourceId) {
    let mut app = app();
    let gateway = app.ty("Gateway", &[]);
    let fake = app.function("fake_gateway", gateway, &[]);
    app.flavors(fake, &["dev"]);
    let missing = app.ty("Cloud", &[]);
    let real = app.function("real_gateway", gateway, &[want("cloud", missing)]);
    app.flavors(real, &["release"]);
    let unit = app.unit("Pay", &[want("gateway", gateway)]);
    (app, gateway, unit)
}

#[test]
fn each_flavor_gets_its_own_and_needs_nothing_of_the_other() {
    let (mut app, _, unit) = pay();
    assert_eq!(
        app.start(&[unit]),
        ["fake_gateway", "Pay gateway=fake_gateway"]
    );
    app.flavor = "release".into();
    let error = app.error(&[unit]);
    assert!(error.starts_with("real_gateway.cloud needs Cloud, but nothing provides it"));
}

#[test]
fn a_flavor_without_a_provider_lists_the_others() {
    let (mut app, _, unit) = pay();
    app.flavor = "uat".into();
    assert_eq!(
        app.error(&[unit]),
        "Pay.gateway needs Gateway, but there is no provider in the flavor 'uat'. Providers exist \
         for: dev, release. Add one for 'uat' with flavor= on @provider, @service or @repo."
    );
}

#[test]
fn a_listed_provider_of_another_flavor_is_refused() {
    let (mut app, _, unit) = pay();
    let (_, only) = app.class("ReleaseOnly", &[], &[]);
    app.flavors(only, &["release"]);
    assert_eq!(
        app.error_with(&[unit], &[only], &[]),
        "ReleaseOnly is for the flavor release, not 'dev'. Remove it from provide=[...], or use \
         replace=[...] in a test."
    );
}

#[test]
fn a_list_holds_only_the_active_flavor() {
    let mut app = app();
    let rule = app.ty("Rule", &[]);
    app.class("PlainRule", &[rule], &[]);
    for (name, flavor) in [("DevRule", "dev"), ("ReleaseRule", "release")] {
        let (_, source) = app.class(name, &[rule], &[]);
        app.flavors(source, &[flavor]);
    }
    let unit = app.unit("Rules", &[every("rules", rule)]);
    assert_eq!(app.start(&[unit])[2], "every Rule(PlainRule, DevRule)");
}

#[test]
fn a_flavored_match_is_not_dropped_for_a_listed_value() {
    let mut app = app();
    let tone = app.ty("Tone", &[]);
    let (_, dev) = app.class("DevTone", &[tone], &[]);
    app.flavors(dev, &["dev"]);
    let listed = app.source("Tone", Kind::Object, tone, &[]);
    let unit = app.unit("Chime", &[want("tone", tone)]);
    let error = app.error_with(&[unit], &[listed], &[]);
    let wanted = "Chime.tone needs Tone, but there is more than one: Tone, DevTone at app:0.";
    assert!(error.starts_with(wanted), "{error}");
}

#[test]
fn a_client_can_never_send_a_provided_type() {
    let (mut app, gateway, _) = pay();
    let check = app.ty("Check", &[]);
    let (below, source) = app.class("DbCheck", &[check], &[]);
    app.label(source, "db");
    let free = app.ty("Order", &[]);
    // Also where only another flavor provides it.
    app.flavor = "uat".into();
    let other = app.unit("Shop", &[]);
    let mut graph = app.graph(&[other], &[], &[]).unwrap();
    assert_eq!(
        graph.provider_of(gateway, false).unwrap(),
        Some("fake_gateway")
    );
    // A list of a type also counts what is below it. A single value does not.
    assert_eq!(graph.provider_of(check, true).unwrap(), Some("DbCheck"));
    assert_eq!(graph.provider_of(check, false).unwrap(), None);
    assert_eq!(graph.provider_of(below, false).unwrap(), Some("DbCheck"));
    assert_eq!(graph.provider_of(free, true).unwrap(), None);
}
