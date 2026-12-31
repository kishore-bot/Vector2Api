//! Two-step login and recovery codes.

use super::helpers::{PASSWORD, Rig, caller, rig, run, second};
use super::passkey_code::{add, options};
use crate::fault::Fault;
use crate::flows::api_keys::{self, NewKey};
use crate::flows::{sign_in, two_step};
use crate::rules::totp;
use crate::secret::Secret;
use crate::store::Account;

pub(super) fn unbase32(text: &str) -> Vec<u8> {
    let (mut out, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for letter in text.bytes() {
        let value = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".iter().position(|l| *l == letter).expect("letter");
        buffer = (buffer << 5) | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

pub(super) fn code(secret: &[u8], rig: &Rig) -> String {
    format!("{:06}", totp::code_at(secret, rig.state.now() / totp::PERIOD, 6))
}

/// Ann with two-step login on: her secret and recovery codes.
pub(super) async fn turned_on(rig: &Rig) -> (Account, Vec<u8>, Vec<Secret>) {
    turned_on_as(rig, "ann").await
}

pub(super) async fn turned_on_as(rig: &Rig, name: &str) -> (Account, Vec<u8>, Vec<Secret>) {
    let ann = rig.account(name, &[]).await;
    let password = Secret::new(PASSWORD.into());
    let new = two_step::start(&rig.state, &caller(&ann), &password, None).await.expect("secret");
    let secret = unbase32(new.secret.expose());
    let codes = two_step::confirm(&rig.state, &caller(&ann), &code(&secret, rig), None).await.expect("on");
    rig.pass(totp::PERIOD);
    (ann, secret, codes)
}

pub(super) async fn attempt(rig: &Rig, given: &str) -> Result<(), Fault> {
    let password = Secret::new(PASSWORD.into());
    sign_in::log_in(&rig.state, "ann", &password, given, None, None).await.map(drop)
}

#[test]
fn the_start_says_what_logs_in_without_a_code() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let password = Secret::new(PASSWORD.into());
        let new = two_step::start(&rig.state, &caller(&ann), &password, None).await.expect("secret");
        assert_eq!((new.api_keys, new.passkeys), (0, 0));
        let key = NewKey { name: "script", permissions: &[], expires_in: "" };
        api_keys::create(&rig.state, &caller(&ann), &password, "", key, None).await.expect("key");
        let asked = options(&rig, &ann, "").await.expect("challenge");
        add(&rig, &ann, &asked, 1).await.expect("added");
        let new = two_step::start(&rig.state, &caller(&ann), &password, None).await.expect("secret");
        assert_eq!((new.api_keys, new.passkeys), (1, 1));
    });
}

#[test]
fn the_login_needs_a_code_and_no_code_works_twice() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, codes) = turned_on(&rig).await;
        assert_eq!(attempt(&rig, "").await, Err(Fault::Forbidden(sign_in::CODE_NEEDED)));
        let now = code(&secret, &rig);
        assert_eq!(attempt(&rig, &now).await, Ok(()));
        assert!(attempt(&rig, &now).await.is_err(), "the code again");
        assert_eq!(codes.len(), totp::RECOVERY_CODES);
        assert_eq!(attempt(&rig, codes[0].expose()).await, Ok(()));
        assert!(attempt(&rig, codes[0].expose()).await.is_err(), "the recovery code again");
        let stored = rig.store.data().totp[&ann.id].sealed.clone();
        assert!(!stored.contains(&crate::crypto::hex(&secret)), "sealed");
        assert!(rig.store.data().recovery.iter().all(|(_, id)| codes.iter().all(|c| c.expose() != id)));
    });
}

#[test]
fn asking_without_a_code_gives_a_guesser_no_more_tries() {
    run(async {
        let rig = rig(&[]);
        let (_, secret, _) = turned_on(&rig).await;
        for _ in 0..5 {
            assert!(attempt(&rig, "000000").await.is_err());
            drop(attempt(&rig, "").await);
        }
        assert!(attempt(&rig, &code(&secret, &rig)).await.is_err(), "codes are locked");
    });
}

#[test]
fn it_is_turned_off_with_password_and_code() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, _) = turned_on(&rig).await;
        let password = Secret::new(PASSWORD.into());
        let off = two_step::stop(&rig.state, &caller(&ann), &password, "000000", None).await;
        assert!(off.is_err());
        let now = code(&secret, &rig);
        two_step::stop(&rig.state, &caller(&ann), &password, &now, None).await.expect("off");
        assert_eq!(attempt(&rig, "").await, Ok(()));
    });
}

#[test]
fn a_login_seals_the_secret_with_the_new_key() {
    run(async {
        const OLD: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
        const NEW: &str = "HxseHRwbGhkYFxYVFBMSERAPDg0MCwoJCAcGBQQDAgE=";
        let first = rig(&[]);
        let (ann, secret, codes) = turned_on(&first).await;
        let sealed = |rig: &Rig| rig.store.data().totp[&ann.id].sealed.clone();
        let old = sealed(&first);
        let both = second(&first, &[("data", NEW.into()), ("previous_data", OLD.into())]);
        // A recovery code and a wrong code open nothing.
        assert_eq!(attempt(&both, codes[0].expose()).await, Ok(()));
        assert!(attempt(&both, "000000").await.is_err());
        assert_eq!(sealed(&both), old);
        assert_eq!(attempt(&both, &code(&secret, &both)).await, Ok(()));
        assert_ne!(sealed(&both), old);
        // From now on the old key is not needed for her.
        both.pass(totp::PERIOD);
        let after = second(&both, &[("data", NEW.into())]);
        assert_eq!(attempt(&after, &code(&secret, &after)).await, Ok(()));
    });
}
