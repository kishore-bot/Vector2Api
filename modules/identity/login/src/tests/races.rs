//! A password reset against everything that was proven before it.

use std::time::Instant;

use super::helpers::{PASSWORD, Rig, caller, rig, run, settle};
use crate::flows::api_keys::{self, NewKey};
use crate::flows::{admin, reset};
use crate::secret::Secret;
use crate::services::verify::judge;
use crate::store::{Account, ApiKey, Passkey, StoreError};

const MAIL: &str = "ann@example.org";
const NEW: &str = "a new long password";

fn password(text: &str) -> Secret {
    Secret::new(text.into())
}

fn passkey(user: &str, name: &str) -> Passkey {
    Passkey {
        id: format!("id of {name}"),
        user: user.to_owned(),
        name: name.to_owned(),
        algorithm: -8,
        public_key: String::new(),
        counter: 0,
        added: 100,
        last_used: 0,
    }
}

fn key(account: &Account) -> ApiKey {
    ApiKey {
        id: "k".into(),
        user: account.id.clone(),
        digest: "d".into(),
        tenant: account.tenant.clone(),
        name: "late".into(),
        cap: Vec::new(),
        expires: 0,
    }
}

async fn link(rig: &Rig) -> String {
    reset::forgot(&rig.state, MAIL).expect("asked");
    settle().await;
    rig.mails.code()
}

async fn make_key(rig: &Rig, account: &Account) -> Secret {
    let new = NewKey { name: "script", permissions: &[], expires_in: "" };
    let made = api_keys::create(&rig.state, &caller(account), &password(PASSWORD), "", new, None).await;
    made.expect("key").0
}

#[test]
fn a_reset_ends_the_keys_keeps_the_passkeys_and_tells() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        let one = make_key(&rig, &ann).await;
        make_key(&rig, &ann).await;
        rig.state.store.add_passkey(&passkey(&ann.id, "phone"), 0, 20).await.expect("added");
        let code = link(&rig).await;
        let done = reset::reset(&rig.state, &code, &password(NEW), None).await.expect("set");
        assert_eq!(done.api_keys_ended, 2);
        assert_eq!(done.passkeys.len(), 1);
        assert!(rig.store.data().keys.is_empty());
        assert_eq!(rig.store.data().passkeys.len(), 1);
        // This worker forgets them at once.
        assert!(judge(&rig.state, one.expose(), Instant::now()).is_err());
        settle().await;
        let (to, text) = rig.mails.all().pop().expect("a mail");
        assert_eq!(to, MAIL);
        assert!(text.contains("API keys ended: 2") && text.contains("phone"), "{text}");
        assert!(!text.contains("token=") && !text.contains("https://"), "{text}");
    });
}

#[test]
fn a_key_that_was_proven_before_a_reset_is_not_stored() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        let code = link(&rig).await;
        reset::reset(&rig.state, &code, &password(NEW), None).await.expect("set");
        // What `create` holds after the proof: the account as it was.
        let late = rig.state.store.add_key(&key(&ann), ann.epoch, 20).await;
        assert_eq!(late, Err(StoreError::Changed));
        assert!(rig.store.data().keys.is_empty());
    });
}

#[test]
fn create_and_reset_at_once_leave_no_key() {
    run(async {
        for _ in 0..3 {
            let rig = rig(&[]);
            let ann = rig.account(MAIL, &[]).await;
            let code = link(&rig).await;
            let new = NewKey { name: "script", permissions: &[], expires_in: "" };
            let who = caller(&ann);
            let (given, fresh) = (password(PASSWORD), password(NEW));
            let (_, done) = tokio::join!(
                api_keys::create(&rig.state, &who, &given, "", new, None),
                reset::reset(&rig.state, &code, &fresh, None)
            );
            done.expect("set");
            assert!(rig.store.data().keys.is_empty());
        }
    });
}

#[test]
fn a_reset_of_a_disabled_account_or_an_old_epoch_changes_nothing() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        make_key(&rig, &ann).await;
        let before = rig.store.data().accounts[&ann.id].password.clone();
        let old = rig.state.store.reset_password(&ann.id, ann.epoch + 1, "hash", 1).await;
        assert!(old.expect("asked").is_none());
        admin::set_enabled(&rig.state, "acme", &ann.id, false).await.expect("off");
        let epoch = rig.store.data().accounts[&ann.id].epoch;
        let off = rig.state.store.reset_password(&ann.id, epoch, "hash", 1).await;
        assert!(off.expect("asked").is_none());
        let data = rig.store.data();
        assert_eq!(data.accounts[&ann.id].password, before);
        assert_eq!(data.keys.len(), 1);
    });
}

#[test]
fn no_way_in_is_added_with_the_epoch_of_before() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        assert!(rig.state.store.start_totp(&ann.id, ann.epoch, "sealed").await.expect("started"));
        let code = link(&rig).await;
        reset::reset(&rig.state, &code, &password(NEW), None).await.expect("set");
        let store = &rig.state.store;
        let added = store.add_passkey(&passkey(&ann.id, "thief"), ann.epoch, 20).await;
        assert_eq!(added, Err(StoreError::Changed));
        assert_eq!(store.start_totp(&ann.id, ann.epoch, "other").await, Err(StoreError::Changed));
        assert_eq!(store.remove_totp(&ann.id, ann.epoch).await, Err(StoreError::Changed));
        // With the new epoch too: the secret of before the reset never turns on.
        assert_eq!(store.enable_totp(&ann.id, ann.epoch + 1, "sealed", 1, &[]).await, Ok(false));
        assert!(rig.store.data().passkeys.is_empty());
    });
}

#[test]
fn a_disabled_account_gets_no_key() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        admin::set_enabled(&rig.state, "acme", &ann.id, false).await.expect("off");
        let epoch = rig.store.data().accounts[&ann.id].epoch;
        assert_eq!(rig.state.store.add_key(&key(&ann), epoch, 20).await, Err(StoreError::Changed));
    });
}
