//! Access tokens of ended sessions are refused.

use std::sync::atomic::Ordering;
use std::time::Instant;

use v2_sdk::{Reply, Val};

use super::helpers::{PASSWORD, Rig, START, caller, rig, run};
use crate::ended::EndedTable;
use crate::flows::ended::read_ended;
use crate::flows::{admin, api_keys, session, sign_in};
use crate::rules::access::Subject;
use crate::secret::Secret;
use crate::services::rights::direct;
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
                    let fresh = sign_in::change_password(&rig.state, &caller(&account), &old, &new, "", None, None)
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
    let who = Subject { user: "u", tenant: "acme", permissions: &[], epoch: 0, sid: "s", authenticated: None, key: None, client: None };
    let token = rig.state.signer.sign(&who, START, 60).expect("token");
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
        api_keys::create(&rig.state, &caller(&ann), &password, "", new, None).await.expect("key");
        let next = Secret::new("another long password".into());
        let tokens = sign_in::change_password(&rig.state, &caller(&ann), &password, &next, "", None, None).await;
        assert_eq!(tokens.expect("changed").api_keys, Some(1));
        assert_eq!(api_keys::remove_all(&rig.state, &caller(&ann)).await, Ok(1));
        assert!(rig.store.data().keys.is_empty());
    });
}

#[test]
fn logging_out_one_session_ends_its_access_token_and_no_other() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let (first, second) = (rig.log_in("ann").await, rig.log_in("ann").await);
        session::log_out(&rig.state, first.refresh.expose(), None).await.expect("out");
        assert!(!good(&rig, &first.access), "at once");
        assert!(good(&rig, &second.access));
        other_worker(&rig);
        read_ended(&rig.state).await;
        assert!(!good(&rig, &first.access), "after the read");
        assert!(good(&rig, &second.access));
    });
}

#[test]
fn a_later_read_takes_the_new_ones_and_keeps_the_old() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let other = EndedTable::default();
        for round in 1..=2 {
            let tokens = rig.log_in("ann").await;
            session::log_out(&rig.state, tokens.refresh.expose(), None).await.expect("out");
            assert!(!other.renew(&*rig.state.store, START).await.expect("read"), "nothing is left out");
            let ended: Vec<String> = rig.store.data().ended_sessions.keys().cloned().collect();
            assert_eq!(ended.len(), round);
            assert!(ended.iter().all(|sid| other.refuses_session(sid)), "round {round}");
        }
    });
}

#[test]
fn a_used_refresh_token_ends_the_access_tokens_of_the_session() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let first = rig.log_in("ann").await;
        let second = session::refresh(&rig.state, first.refresh.expose(), None).await.expect("next");
        assert!(session::refresh(&rig.state, first.refresh.expose(), None).await.is_err(), "used");
        assert!(!good(&rig, &first.access) && !good(&rig, &second.access));
    });
}

#[test]
fn a_made_up_session_notes_nothing() {
    run(async {
        let rig = rig(&[]);
        let token = format!("{}.secret", "a".repeat(32));
        session::log_out(&rig.state, &token, None).await.expect("nothing to do");
        assert!(rig.store.data().ended_sessions.is_empty());
    });
}

#[test]
fn an_account_that_is_switched_off_or_deleted_loses_its_stored_roles() {
    run(async {
        let rig = rig(&[]);
        let (ann, bob) = (rig.account("ann", &[]).await, rig.account("bob", &[]).await);
        admin::set_enabled(&rig.state, "acme", &ann.id, false).await.expect("off");
        admin::set_enabled(&rig.state, "acme", &ann.id, true).await.expect("on");
        admin::delete(&rig.state, "acme", &bob.id).await.expect("gone");
        assert!(admin::delete(&rig.state, "beta", &ann.id).await.is_err(), "another tenant");
        let asked = [("acme".to_owned(), ann.id.clone()), ("acme".to_owned(), bob.id.clone())];
        assert_eq!(rig.forgotten.all(), asked);
    });
}

#[test]
fn direct_rights_are_those_of_today() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &["a", "b"]).await;
        let now = |tenant: &'static str, id: String| {
            let state = rig.state.clone();
            async move { direct(&state, tenant, &id).await.expect("read") }
        };
        assert_eq!(now("acme", ann.id.clone()).await, Some(vec!["a".into(), "b".into()]));
        admin::set_permissions(&rig.state, "acme", &ann.id, &["b".into()]).await.expect("set");
        assert_eq!(now("acme", ann.id.clone()).await, Some(vec!["b".into()]));
        assert_eq!(now("beta", ann.id.clone()).await, None);
        admin::set_enabled(&rig.state, "acme", &ann.id, false).await.expect("off");
        assert_eq!(now("acme", ann.id.clone()).await, Some(Vec::new()));
        admin::delete(&rig.state, "acme", &ann.id).await.expect("gone");
        assert_eq!(now("acme", ann.id.clone()).await, None);
    });
}

/// The engine lets an answer go on whose token only ran out, so a logout must be told
/// apart from it, also later.
#[test]
fn a_logout_counts_also_after_the_end_of_the_token() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.access;
        let code = || judge(&rig.state, token.expose(), Instant::now()).err().map(|error| error.code().to_owned());
        assert_eq!(code(), None);
        rig.pass(3600);
        assert_eq!(code().as_deref(), Some("E_RAN_OUT"));
        session::log_out_all(&rig.state, &caller(&ann)).await.expect("out");
        assert_eq!(code().as_deref(), Some("E_UNAUTHENTICATED"));
    });
}
