//! Access tokens of ended sessions are refused.

use std::sync::atomic::Ordering;
use std::time::Instant;

use v2_sdk::{Reply, Val};

use super::helpers::{PASSWORD, Rig, START, caller, rig, run};
use crate::flows::ended::read_ended;
use crate::flows::{admin, api_keys, session, sign_in};
use crate::secret::Secret;
use crate::services::verify::judge;

fn good(rig: &Rig, token: &Secret) -> bool {
    judge(&rig.state, token.expose(), Instant::now()).is_ok()
}

/// A second worker on the same database: it has read nothing yet.
fn other_worker(rig: &Rig) {
    rig.state.ended.forget_all();
}

#[test]
fn the_engine_keeps_a_token_answer_a_few_seconds_only() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.access;
        let Ok(Reply::Value(Val::List(parts))) = judge(&rig.state, token.expose(), Instant::now()) else {
            panic!("refused");
        };
        assert_eq!(parts[4], Val::Int(START + 5));
    });
}

#[test]
fn each_end_refuses_the_older_tokens_here_and_elsewhere() {
    run(async {
        let rig = rig(&[]);
        for (name, way) in [("ann", 0), ("bob", 1), ("cas", 2), ("dee", 3)] {
            let account = rig.account(name, &[]).await;
            let token = rig.log_in(name).await.access;
            assert!(good(&rig, &token));
            match way {
                0 => session::log_out_all(&rig.state, &caller(&account)).await.expect("out"),
                1 => admin::set_enabled(&rig.state, "acme", &account.id, false).await.expect("off"),
                2 => admin::delete(&rig.state, "acme", &account.id).await.expect("gone"),
                _ => {
                    let (old, new) = (Secret::new(PASSWORD.into()), Secret::new("another long password".into()));
                    let fresh = sign_in::change_password(&rig.state, &caller(&account), &old, &new, None)
                        .await
                        .expect("changed");
                    assert!(good(&rig, &fresh.access), "the new token counts");
                }
            }
            assert!(!good(&rig, &token), "{name}, at once");
            other_worker(&rig);
            read_ended(&rig.state).await;
            assert!(!good(&rig, &token), "{name}, after the read");
        }
    });
}

#[test]
fn a_failed_read_keeps_what_is_known() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.access;
        session::log_out_all(&rig.state, &caller(&ann)).await.expect("out");
        rig.store.ended_broken.store(true, Ordering::Relaxed);
        read_ended(&rig.state).await;
        assert!(!good(&rig, &token));
    });
}

#[test]
fn a_token_without_an_epoch_is_refused() {
    let rig = rig(&[]);
    let token = rig.state.signer.sign("u", "acme", &[], 0, START, 60).expect("token");
    let mut parts: Vec<&str> = token.expose().split('.').collect();
    let claims = String::from_utf8(crate::crypto::unb64(parts[1]).expect("b64")).expect("text");
    assert!(claims.contains("\"epoch\":0,"));
    let without = crate::crypto::b64(claims.replace("\"epoch\":0,", "").as_bytes());
    parts[1] = &without;
    assert!(rig.state.signer.verify(&parts.join("."), START).is_none());
    assert!(serde_json::from_str::<crate::rules::access::Claims>(&claims.replace("\"epoch\":0,", "")).is_err());
}

#[test]
fn a_change_of_password_says_how_many_keys_stay() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let password = Secret::new(PASSWORD.into());
        let new = api_keys::NewKey { name: "script", permissions: &[], expires_in: "" };
        api_keys::create(&rig.state, &caller(&ann), &password, new, None).await.expect("key");
        let next = Secret::new("another long password".into());
        let tokens = sign_in::change_password(&rig.state, &caller(&ann), &password, &next, None).await;
        assert_eq!(tokens.expect("changed").api_keys, Some(1));
        assert_eq!(api_keys::remove_all(&rig.state, &caller(&ann)).await, Ok(1));
        assert!(rig.store.data().keys.is_empty());
    });
}
