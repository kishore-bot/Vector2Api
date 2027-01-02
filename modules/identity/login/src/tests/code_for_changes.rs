//! With two-step login on, a new API key and a new password ask the code too.

use super::helpers::{PASSWORD, Rig, caller, rig, run};
use super::two_step::{attempt, code, turned_on};
use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::api_keys::{self, NewKey};
use crate::flows::sign_in;
use crate::rules::totp;
use crate::secret::Secret;
use crate::store::Account;

const NEXT: &str = "another horse battery";

fn secret(text: &str) -> Secret {
    Secret::new(text.into())
}

const NEEDED: Option<Fault> = Some(Fault::Forbidden(sign_in::CODE_NEEDED));
const FAILED: Option<Fault> = Some(Fault::Forbidden(FAILED_LOGIN));

async fn key(rig: &Rig, who: &Account, password: &str, given: &str) -> Option<Fault> {
    let new = NewKey { name: "script", permissions: &[], expires_in: "" };
    api_keys::create(&rig.state, &caller(who), &secret(password), given, new, None).await.err()
}

async fn change(rig: &Rig, who: &Account, old: &str, given: &str) -> Option<Fault> {
    let (old, new) = (secret(old), secret(NEXT));
    sign_in::change_password(&rig.state, &caller(who), &old, &new, given, None, None).await.err()
}

fn keys(rig: &Rig) -> usize {
    rig.store.data().keys.len()
}

fn password_of(rig: &Rig, who: &Account) -> String {
    rig.store.data().accounts[&who.id].password.clone()
}

#[test]
fn without_two_step_nothing_new_is_asked() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        assert_eq!(key(&rig, &ann, PASSWORD, "").await, None);
        assert_eq!(change(&rig, &ann, PASSWORD, "").await, None);
    });
}

#[test]
fn a_new_key_asks_the_code() {
    run(async {
        let rig = rig(&[]);
        let (ann, app, _) = turned_on(&rig).await;
        assert_eq!(key(&rig, &ann, PASSWORD, "").await, NEEDED);
        assert_eq!(key(&rig, &ann, PASSWORD, "000000").await, FAILED);
        assert_eq!(keys(&rig), 0, "a refused request makes none");
        let now = code(&app, &rig);
        assert_eq!(key(&rig, &ann, PASSWORD, &now).await, None);
        assert_eq!(key(&rig, &ann, PASSWORD, &now).await, FAILED, "the code again");
        assert_eq!(keys(&rig), 1);
    });
}

#[test]
fn a_new_password_asks_the_code() {
    run(async {
        let rig = rig(&[]);
        let (ann, app, codes) = turned_on(&rig).await;
        let before = password_of(&rig, &ann);
        assert_eq!(change(&rig, &ann, PASSWORD, "").await, NEEDED);
        assert_eq!(change(&rig, &ann, PASSWORD, "000000").await, FAILED);
        assert_eq!(password_of(&rig, &ann), before, "a refused request changes nothing");
        let now = code(&app, &rig);
        assert_eq!(attempt(&rig, &now).await, Ok(()));
        assert_eq!(change(&rig, &ann, PASSWORD, &now).await, FAILED, "used by a log-in");
        assert_eq!(change(&rig, &ann, PASSWORD, codes[0].expose()).await, None);
        assert_eq!(change(&rig, &ann, NEXT, codes[0].expose()).await, FAILED, "the recovery code again");
    });
}

#[test]
fn a_wrong_password_leaves_the_code_unused() {
    run(async {
        let rig = rig(&[]);
        let (ann, _, codes) = turned_on(&rig).await;
        let given = codes[0].expose();
        assert_eq!(key(&rig, &ann, "not the password", given).await, FAILED);
        assert_eq!(change(&rig, &ann, "not the password", given).await, FAILED);
        assert_eq!(key(&rig, &ann, PASSWORD, given).await, None);
        assert_eq!(change(&rig, &ann, "not the password", codes[1].expose()).await, FAILED);
        assert_eq!(change(&rig, &ann, PASSWORD, codes[1].expose()).await, None);
    });
}

#[test]
fn a_bad_request_leaves_the_code_unused() {
    run(async {
        let rig = rig(&[]);
        let (ann, _, codes) = turned_on(&rig).await;
        let more = ["orders:read".to_owned()];
        let new = NewKey { name: "script", permissions: &more, expires_in: "" };
        let given = codes[0].expose();
        let refused = api_keys::create(&rig.state, &caller(&ann), &secret(PASSWORD), given, new, None).await;
        assert!(refused.is_err(), "a permission that the account does not have");
        assert_eq!(key(&rig, &ann, PASSWORD, given).await, None);
    });
}

#[test]
fn wrong_codes_here_lock_the_codes() {
    run(async {
        let rig = rig(&[]);
        let (ann, app, _) = turned_on(&rig).await;
        for turn in 0..5 {
            let wrong = match turn % 2 {
                0 => key(&rig, &ann, PASSWORD, "000000").await,
                _ => change(&rig, &ann, PASSWORD, "000000").await,
            };
            assert_eq!(wrong, FAILED);
        }
        let now = code(&app, &rig);
        assert_eq!(key(&rig, &ann, PASSWORD, &now).await, FAILED, "locked here");
        assert_eq!(change(&rig, &ann, PASSWORD, &now).await, FAILED);
        assert!(attempt(&rig, &now).await.is_err(), "and at the log-in");
        rig.pass(totp::PERIOD * 40);
        assert_eq!(key(&rig, &ann, PASSWORD, &code(&app, &rig)).await, None);
    });
}
