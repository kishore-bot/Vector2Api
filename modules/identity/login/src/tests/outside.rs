//! Tokens for other programs: what they say, what they may do and when they end.

use std::collections::HashMap;
use std::time::Instant;

use serde_json::{Map, Value, json};
use v2_sdk::{Reply, Val};

use super::helpers::{Rig, caller, list, rig, run};
use crate::crypto;
use crate::flows::outside::{self, Grant, PROGRAM};
use crate::flows::{Caller, admin, full_account, session};
use crate::secret::Secret;
use crate::services::{rights::direct, verify::judge};
use crate::store::Account;

fn names(all: &[&str]) -> Vec<String> {
    all.iter().map(|&one| one.to_owned()).collect()
}

fn grant<'a>(owner: &'a Account, scope: &'a [String], sid: &'a str) -> Grant<'a> {
    Grant {
        tenant: &owner.tenant,
        user: &owner.id,
        epoch: owner.epoch,
        client: "phone",
        scope,
        sid,
        authenticated: Some(5),
        key: None,
        left: 100,
    }
}

fn judged(rig: &Rig, token: &Secret) -> Option<Vec<Val>> {
    match judge(&rig.state, token.expose(), Instant::now()) {
        Ok(Reply::Value(Val::List(items))) => Some(items),
        Ok(other) => panic!("not a list: {other:?}"),
        Err(error) => {
            assert_eq!(error.code(), "E_UNAUTHENTICATED");
            None
        }
    }
}

fn claims(token: &Secret) -> Value {
    let part = token.expose().split('.').nth(1).expect("claims");
    serde_json::from_slice(&crypto::unb64(part).expect("base64")).expect("JSON")
}

#[test]
fn a_token_for_a_program_is_capped_and_says_no_more_to_others() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &["read", "delete", "member"]).await;
        let scope = names(&["read", "by role"]);
        let given = outside::person(&rig.state, &grant(&ann, &scope, "s1"), false, None).await.expect("ok").expect("given");
        assert_eq!((given.seconds, given.id.is_none()), (100, true), "no longer than the grant");
        let said = claims(&given.access);
        assert_eq!((&said["permissions"], &said["scope"]), (&json!(["read"]), &json!("read by role")));
        assert_eq!((&said["client_id"], &said["aud"]), (&json!("phone"), &json!("vector2")));
        let got = judged(&rig, &given.access).expect("good");
        // The role name comes through, for the engine; the cap keeps what it gives small.
        assert_eq!((&got[2], &got[3]), (&list(&["delete", "member", "read"]), &list(&["read", "by role"])));
        // The engine calls a caller with a cap limited.
        let limited = Caller { limited: true, ..caller(&ann) };
        assert!(full_account(&limited).is_err());
        let whole = rig.log_in("ann").await.access;
        assert_eq!(judged(&rig, &whole).expect("good")[3], Val::Null);
        assert!(claims(&whole).get("client_id").is_none());
    });
}

#[test]
fn what_ends_the_sessions_of_a_person_ends_the_grants_too() {
    run(async {
        for end in ["logout everywhere", "switched off", "the grant alone"] {
            let rig = rig(&[]);
            let ann = rig.account("ann", &["read"]).await;
            let scope = names(&["read"]);
            let one = outside::person(&rig.state, &grant(&ann, &scope, "s1"), false, None).await.expect("ok").expect("given");
            let two = outside::person(&rig.state, &grant(&ann, &scope, "s2"), false, None).await.expect("ok").expect("given");
            assert!(judged(&rig, &one.access).is_some());
            match end {
                "logout everywhere" => session::log_out_all(&rig.state, &caller(&ann)).await.expect("out"),
                "switched off" => admin::set_enabled(&rig.state, "acme", &ann.id, false).await.map(drop).expect("off"),
                _ => outside::end(&rig.state, "s1").await.expect("ended"),
            }
            assert!(judged(&rig, &one.access).is_none(), "{end}");
            let alone = end == "the grant alone";
            assert_eq!(judged(&rig, &two.access).is_some(), alone, "{end}");
            let next = outside::person(&rig.state, &grant(&ann, &scope, "s2"), false, None).await.expect("ok");
            assert_eq!(next.is_some(), alone, "{end}: a grant of the old epoch gives nothing");
        }
    });
}

#[test]
fn a_grant_never_reaches_another_tenant_or_a_dead_account() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &["read"]).await;
        let scope = names(&["read"]);
        let good = grant(&ann, &scope, "s");
        for wrong in [
            Grant { tenant: "other", ..grant(&ann, &scope, "s") },
            Grant { user: "nobody", ..grant(&ann, &scope, "s") },
            Grant { epoch: ann.epoch + 1, ..grant(&ann, &scope, "s") },
            Grant { left: 0, ..grant(&ann, &scope, "s") },
        ] {
            assert!(outside::person(&rig.state, &wrong, false, None).await.expect("ok").is_none());
        }
        assert!(outside::person(&rig.state, &good, false, None).await.expect("ok").is_some());
        assert_eq!(outside::account(&rig.state, "acme", &ann.id).await.expect("ok"), Some((ann.epoch, "ann".into())));
        assert_eq!(outside::account(&rig.state, "other", &ann.id).await.expect("ok"), None);
    });
}

#[test]
fn an_id_token_names_the_person_and_opens_nothing() {
    run(async {
        let rig = rig(&[("issuer", Val::from("https://login.example"))]);
        let ann = rig.account("ann", &["read"]).await;
        let scope = names(&["openid"]);
        let given = outside::person(&rig.state, &grant(&ann, &scope, "s"), true, Some("n-1")).await.expect("ok").expect("given");
        let id = given.id.expect("asked for");
        let said = claims(&id);
        assert_eq!((&said["aud"], &said["nonce"], &said["auth_time"]), (&json!("phone"), &json!("n-1"), &json!(5)));
        assert_eq!((&said["sub"], &said["tenant"]), (&json!(ann.id), &json!("acme")));
        assert_eq!((&said["iss"], &said["preferred_username"]), (&json!("https://login.example"), &json!("ann")));
        assert!(judged(&rig, &id).is_none(), "it is no access token");
    });
}

#[test]
fn a_program_acts_for_itself_in_its_tenant_only() {
    run(async {
        let rig = rig(&[]);
        let scope = names(&["read"]);
        assert!(outside::program(&rig.state, "nightly", &scope, "s", None).expect("ok").is_none(), "nobody said it");
        let programs = HashMap::from([("nightly".to_owned(), ("acme".to_owned(), names(&["read", "write"])))]);
        rig.state.outside.told(Map::new(), programs.clone()).expect("once");
        rig.state.outside.told(Map::new(), programs).expect("the same again");
        assert!(rig.state.outside.told(Map::new(), HashMap::new()).is_err(), "something else");
        let given = outside::program(&rig.state, "nightly", &scope, "s", None).expect("ok").expect("given");
        let got = judged(&rig, &given.access).expect("good");
        assert_eq!((&got[0], &got[1]), (&Val::from("acme"), &Val::from("client:nightly")));
        assert_eq!(got[3], list(&["read"]));
        let user = format!("{PROGRAM}nightly");
        // Work that it started keeps what the settings say today.
        assert_eq!(direct(&rig.state, "acme", &user).await.expect("ok"), Some(names(&["read", "write"])));
        assert_eq!(direct(&rig.state, "other", &user).await.expect("ok"), None);
        assert_eq!(direct(&rig.state, "acme", "client:gone").await.expect("ok"), None);
        outside::end(&rig.state, "s").await.expect("ended");
        assert!(judged(&rig, &given.access).is_none());
    });
}
