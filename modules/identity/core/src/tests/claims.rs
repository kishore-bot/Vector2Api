//! Claims: issuer, audience, times, and who the caller is.

use serde_json::{Value, json};

use super::helpers::*;
use crate::claims::Policy;
use crate::error::Refusal;
use crate::{ClaimName, Identity, TenantRule};

fn check(policy: &Policy, claims: &Value) -> Option<Identity> {
    policy.identity(claims.as_object().expect("object"), NOW)
}

fn with(name: &str, value: Value) -> Value {
    let mut claims = claims();
    claims[name] = value;
    claims
}

fn without(name: &str) -> Value {
    let mut claims = claims();
    claims.as_object_mut().expect("object").remove(name);
    claims
}

#[test]
fn a_good_token_names_the_caller() {
    let found = check(&policy(), &with("permissions", json!(["orders:read"]))).expect("accepted");
    assert_eq!((found.tenant.as_str(), found.user.as_str()), ("blue", "alice"));
    assert_eq!(found.permissions, ["orders:read"]);
    assert_eq!(found.expires, NOW + 300);
    let found = check(&policy(), &with("permissions", json!("a b  c"))).expect("accepted");
    assert_eq!(found.permissions, ["a", "b", "c"]);
}

#[test]
fn wrong_or_missing_claims_are_refused() {
    for (name, value) in [
        ("iss", json!("https://issuer.example/")),
        ("aud", json!("other")),
        ("aud", json!(["orders", 1])),
        ("exp", json!(NOW)),
        ("exp", json!("9999999999")),
        ("exp", json!(-1)),
        ("nbf", json!(NOW + 1)),
        ("nbf", json!(null)),
        ("iat", json!(NOW + 1)),
        ("sub", json!("")),
        ("sub", json!(7)),
        ("tenant", json!(" ")),
        ("tenant", json!("a".repeat(257))),
        ("permissions", json!(true)),
        ("permissions", json!(["a b"])),
        ("permissions", json!(vec!["x"; 65])),
        ("permissions", json!("x ".repeat(65))),
    ] {
        assert_eq!(check(&policy(), &with(name, value.clone())), None, "{name} {value}");
    }
    for name in ["iss", "aud", "exp", "sub", "tenant"] {
        assert_eq!(check(&policy(), &without(name)), None, "no {name}");
    }
}

#[test]
fn leeway_covers_a_small_difference_of_clocks() {
    let mut relaxed = policy();
    relaxed.leeway = 30;
    let ended = |ago: u64| {
        let mut claims = with("exp", json!(NOW - ago));
        // It was valid before it ended.
        claims["nbf"] = json!(NOW - 60);
        claims
    };
    assert!(check(&relaxed, &ended(29)).is_some());
    assert!(check(&relaxed, &ended(30)).is_none());
    assert!(check(&relaxed, &with("nbf", json!(NOW + 30))).is_some());
    assert!(check(&relaxed, &with("iat", json!(NOW + 31))).is_none());
}

#[test]
fn azp_of_an_access_token_counts_when_parties_are_named() {
    let mut named = policy();
    named.parties = vec!["web".into()];
    assert!(check(&named, &with("azp", json!("web"))).is_some());
    assert!(check(&named, &with("azp", json!("other"))).is_none());
    assert!(check(&named, &claims()).is_none());
    assert!(check(&policy(), &with("azp", json!("other"))).is_some());
}

#[test]
fn id_token_rules() {
    let mut id = policy();
    id.client_id = Some(AUDIENCE.into());
    assert!(check(&id, &claims()).is_some());
    assert!(check(&id, &without("iat")).is_none());
    assert!(check(&id, &with("azp", json!("other"))).is_none());
    assert!(check(&id, &with("aud", json!([AUDIENCE, "stranger"]))).is_none());
    // A trusted second audience needs azp.
    id.audiences.push("api".into());
    let both = with("aud", json!([AUDIENCE, "api"]));
    assert!(check(&id, &both).is_none());
    let mut named = both;
    named["azp"] = json!(AUDIENCE);
    assert!(check(&id, &named).is_some());
    assert!(check(&id, &with("aud", json!("api"))).is_none(), "the client must be an audience");
}

#[test]
fn claim_names_fixed_tenant_and_tenant_list() {
    let mut rules = policy();
    rules.permissions = ClaimName(vec!["realm_access".into(), "roles".into()]);
    rules.user = ClaimName::flat("https://issuer.example/claims.user");
    rules.tenant = TenantRule::Fixed("main".into());
    rules.user_prefix = "google:".into();
    let mut claims = without("tenant");
    claims["realm_access"] = json!({"roles": ["admin"]});
    claims["https://issuer.example/claims.user"] = json!("u1");
    let found = check(&rules, &claims).expect("accepted");
    assert_eq!((found.tenant.as_str(), found.user.as_str()), ("main", "google:u1"));
    assert_eq!(found.permissions, ["admin"]);

    let mut listed = policy();
    listed.tenant = TenantRule::Claim { name: ClaimName::flat("tenant"), only: vec!["red".into()] };
    assert!(check(&listed, &super::helpers::claims()).is_none());
}

#[test]
fn a_token_of_a_program_keeps_its_cap_and_a_broken_one_is_refused() {
    let plain = check(&policy(), &claims()).expect("good");
    assert_eq!(plain.cap, None);
    let mut given = with("v2_cap", json!(["orders:read"]));
    given["v2_held"] = json!(["member", "orders:read"]);
    given["permissions"] = json!(["orders:read"]);
    let found = check(&policy(), &given).expect("good");
    assert_eq!((found.cap, found.permissions), (Some(vec!["orders:read".into()]), vec!["member".into(), "orders:read".into()]));
    // Names without a cap are not believed: they say more than `permissions`.
    given.as_object_mut().expect("claims").remove("v2_cap");
    assert_eq!(check(&policy(), &given).expect("good").permissions, ["orders:read"]);
    for broken in [json!(null), json!(7), json!([7]), json!({"a": 1}), json!(["a b"])] {
        assert!(check(&policy(), &with("v2_cap", broken.clone())).is_none(), "{broken}");
    }
}

#[test]
fn a_bound_token_says_its_key_and_a_broken_binding_refuses_it() {
    let key = "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I";
    let found = check(&policy(), &with("cnf", json!({"jkt": key}))).expect("accepted");
    assert_eq!(found.key.as_deref(), Some(key));
    // Another way of binding is not ours to check.
    assert_eq!(check(&policy(), &with("cnf", json!({"x5t#S256": "a"}))).expect("accepted").key, None);
    for bad in [json!("jkt"), json!({"jkt": 1}), json!({"jkt": ""}), json!({"jkt": "short"})] {
        assert!(check(&policy(), &with("cnf", bad.clone())).is_none(), "{bad}");
    }
}

#[test]
fn an_address_that_is_not_proven_names_nobody() {
    let mut rules = policy();
    rules.user = ClaimName::flat("email");
    let with_address = |proven: Option<serde_json::Value>| {
        let mut claims = with("email", json!("ann@example.org"));
        if let Some(proven) = proven {
            claims["email_verified"] = proven;
        }
        claims
    };
    for good in [Some(json!(true)), Some(json!("true"))] {
        assert!(check(&rules, &with_address(good.clone())).is_some(), "{good:?}");
    }
    // A token that says nothing about the address is refused, unless the app says otherwise.
    assert!(check(&rules, &with_address(None)).is_none());
    assert!(check(&policy(), &with_address(None)).is_some(), "`sub` needs no address");
    let mut loose = rules.clone();
    loose.require_email_verified = false;
    assert!(check(&loose, &with_address(None)).is_some());
    for bad in [json!(false), json!("false"), json!(null), json!(1)] {
        assert!(check(&rules, &with_address(Some(bad.clone()))).is_none(), "{bad}");
        assert!(check(&loose, &with_address(Some(bad.clone()))).is_none(), "{bad}: never taken");
        // Who is named by `sub` needs no address.
        assert!(check(&policy(), &with_address(Some(bad))).is_some());
    }
}

/// Only what was good until its `exp` has run out. Every other fault stays one.
#[test]
fn ran_out_is_said_only_of_a_token_that_was_good() {
    let why = |claims: &Value| policy().why(claims.as_object().expect("object"), NOW);
    let mut old = with("exp", json!(NOW - 100));
    old["iat"] = json!(NOW - 400);
    old["nbf"] = json!(NOW - 400);
    assert_eq!(why(&old), Refusal::RanOut);
    let mut other = old.clone();
    other["aud"] = json!("somebody else");
    assert_eq!(why(&other), Refusal::Unauthenticated);
    assert_eq!(why(&with("aud", json!("somebody else"))), Refusal::Unauthenticated);
    assert_eq!(why(&with("exp", json!("text"))), Refusal::Unauthenticated);
}
