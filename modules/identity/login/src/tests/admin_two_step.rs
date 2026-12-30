//! An admin switches two-step login off for a person who is locked out.

use super::helpers::{rig, run};
use super::two_step::{attempt, code, turned_on};
use crate::fault::Fault;
use crate::flows::{admin, session};
use crate::rules::totp;
use crate::secret::Secret;
use crate::services::verify::judge;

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
