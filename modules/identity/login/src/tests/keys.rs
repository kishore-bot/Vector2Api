//! API keys and `identity.verify/1`.

use std::time::{Duration, Instant};

use v2_sdk::{Reply, Val};

use super::helpers::{PASSWORD, START, Rig, caller, rig, run};
use crate::flows::api_keys::{self, NewKey};
use crate::flows::admin;
use crate::secret::Secret;
use crate::services::verify::judge;
use crate::store::Account;

async fn key(rig: &Rig, owner: &Account, permissions: &[&str], expires_in: &str) -> Secret {
    let permissions: Vec<String> = permissions.iter().map(|p| (*p).to_owned()).collect();
    let new = NewKey { name: "script", permissions: &permissions, expires_in };
    let password = Secret::new(PASSWORD.into());
    api_keys::create(&rig.state, &caller(owner), &password, "", new, None).await.expect("key").0
}

fn texts(items: &[&str]) -> Val {
    Val::list(items.iter().map(|i| Val::from(*i)))
}

fn parts(reply: Reply) -> Vec<Val> {
    match reply {
        Reply::Value(Val::List(items)) => items,
        other => panic!("not a list: {other:?}"),
    }
}

#[test]
fn a_key_answers_with_its_cap_and_its_owner_now() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &["read", "write"]).await;
        let key = key(&rig, &ann, &["read"], "").await;
        assert!(key.expose().starts_with("vk_"));
        assert!(rig.store.data().keys.iter().all(|k| k.digest != key.expose()), "only a hash");
        let got = parts(judge(&rig.state, key.expose(), Instant::now()).expect("good"));
        assert_eq!(got[2], texts(&["read", "write"]));
        assert_eq!(got[3], texts(&["read"]));
        assert_eq!(got[4], Val::Int(START));
    });
}

#[test]
fn a_key_cannot_get_more_than_its_owner_has() {
    let text = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect::<Vec<_>>();
    let cap = |wanted: &[&str]| crate::rules::api_key::cap(&text(wanted), &text(&["read"]), &text(&["role:write"]));
    assert_eq!(cap(&["read", "role:write", "read"]).expect("both"), text(&["read", "role:write"]));
    for wanted in ["admin", "", "rea", "role", "role:write read"] {
        assert!(cap(&["read", wanted]).is_err(), "{wanted:?}");
    }
}

#[test]
fn a_removed_expired_or_switched_off_key_stops() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let short = key(&rig, &ann, &[], "90s").await;
        let long = key(&rig, &ann, &[], "").await;
        rig.pass(91);
        assert_eq!(judge(&rig.state, short.expose(), Instant::now()).unwrap_err().code(), "E_UNAUTHENTICATED");
        admin::set_enabled(&rig.state, "acme", &ann.id, false).await.expect("off");
        assert_eq!(judge(&rig.state, long.expose(), Instant::now()).unwrap_err().code(), "E_UNAUTHENTICATED");
    });
}

#[test]
fn an_old_table_judges_no_key_but_tokens_still_count() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let key = key(&rig, &ann, &[], "").await;
        let later = Instant::now() + Duration::from_secs(11);
        assert_eq!(judge(&rig.state, key.expose(), later).unwrap_err().code(), "E_UNAVAILABLE");
        let token = rig.log_in("ann").await.access;
        assert!(judge(&rig.state, token.expose(), later).is_ok());
    });
}

#[test]
fn before_the_first_read_a_key_is_unavailable_not_refused() {
    let rig = rig(&[]);
    let error = judge(&rig.state, "vk_unknown", Instant::now()).unwrap_err();
    assert_eq!(error.code(), "E_UNAVAILABLE");
    let error = judge(&rig.state, "not.a.token", Instant::now()).unwrap_err();
    assert_eq!(error.code(), "E_UNAUTHENTICATED");
}
