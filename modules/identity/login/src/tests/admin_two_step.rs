//! An admin switches two-step login off for a person who is locked out, and removes
//! the passkeys that a thief added.

use super::helpers::{rig, run};
use super::two_step::{attempt, code, turned_on};
use crate::fault::Fault;
use crate::flows::{admin, session};
use crate::rules::totp;
use crate::secret::Secret;
use crate::services::verify::judge;
use crate::store::{Added, FactorStore, Passkey};

#[test]
fn the_person_logs_in_with_the_password_and_every_session_ends() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, codes) = turned_on(&rig).await;
        let password = Secret::new(super::helpers::PASSWORD.into());
        let now = code(&secret, &rig);
        let tokens = crate::flows::sign_in::log_in(&rig.state, "ann", &password, &now, None, None).await.expect("in");
        admin::stop_two_step(&rig.state, "acme", &ann.id).await.expect("off");
        assert!(session::refresh(&rig.state, tokens.refresh.expose(), None).await.is_err());
        assert!(judge(&rig.state, tokens.access.expose(), std::time::Instant::now()).is_err());
        assert!(rig.store.data().totp.is_empty() && rig.store.data().recovery.is_empty());
        assert_eq!(attempt(&rig, "").await, Ok(()));
        rig.pass(totp::PERIOD);
        // The old codes are gone for good, also after it is turned on again.
        assert!(!crate::flows::two_step::check_code(&rig.state, &ann.id, codes[0].expose()).await.expect("asked"));
    });
}

#[test]
fn another_tenant_is_not_found_and_changes_nothing() {
    run(async {
        let rig = rig(&[]);
        let (ann, _, _) = turned_on(&rig).await;
        assert_eq!(admin::stop_two_step(&rig.state, "other", &ann.id).await, Err(Fault::NotFound));
        assert_eq!(admin::stop_two_step(&rig.state, "acme", "nobody").await, Err(Fault::NotFound));
        assert!(rig.store.data().totp[&ann.id].enabled);
        assert_eq!(rig.store.data().accounts[&ann.id].epoch, ann.epoch);
    });
}

#[test]
fn it_works_for_an_account_that_is_off_and_with_totp_off_in_the_settings() {
    run(async {
        let first = rig(&[]);
        let (ann, _, _) = turned_on(&first).await;
        admin::set_enabled(&first.state, "acme", &ann.id, false).await.expect("off");
        let later = super::helpers::second(&first, &[("totp", false.into())]);
        admin::stop_two_step(&later.state, "acme", &ann.id).await.expect("off");
        assert!(later.store.data().totp.is_empty());
    });
}

fn passkey(user: &str, id: &str) -> Passkey {
    Passkey {
        id: id.into(),
        user: user.into(),
        name: "phone".into(),
        algorithm: -7,
        public_key: "00".into(),
        counter: 0,
        added: 1,
        last_used: 0,
    }
}

#[test]
fn an_admin_removes_every_passkey_of_one_person_and_ends_the_sessions() {
    run(async {
        let rig = rig(&[]);
        let (ann, bea) = (rig.account("ann", &[]).await, rig.account("bea", &[]).await);
        for (who, id) in [(&ann, "a"), (&ann, "b"), (&bea, "c")] {
            assert_eq!(rig.store.add_passkey(&passkey(&who.id, id), who.epoch, 20).await.expect("asked"), Added::Yes);
        }
        let password = Secret::new(super::helpers::PASSWORD.into());
        let tokens = crate::flows::sign_in::log_in(&rig.state, "ann", &password, "", None, None).await.expect("in");
        for (tenant, id) in [("other", ann.id.as_str()), ("acme", "nobody")] {
            assert_eq!(admin::remove_passkeys(&rig.state, tenant, id).await, Err(Fault::NotFound));
        }
        assert_eq!(rig.store.data().passkeys.len(), 3);
        assert_eq!(admin::remove_passkeys(&rig.state, "acme", &ann.id).await, Ok(2));
        assert_eq!(rig.store.data().passkeys.keys().collect::<Vec<_>>(), ["c"]);
        assert!(session::refresh(&rig.state, tokens.refresh.expose(), None).await.is_err());
        assert!(judge(&rig.state, tokens.access.expose(), std::time::Instant::now()).is_err());
        assert_eq!(admin::remove_passkeys(&rig.state, "acme", &ann.id).await, Ok(0));
        assert_eq!(rig.store.data().accounts[&bea.id].epoch, bea.epoch, "another person stays logged in");
    });
}
