//! A thief who sends the same proof many times at the same moment gets one use of
//! it at most, and a flood of guesses is counted one by one.

use super::helpers::{PASSWORD, rig, run, settle};
use super::two_step::{attempt, code, turned_on};
use crate::flows::{reset, session, sign_in};
use crate::secret::Secret;
use crate::store::Purpose;

/// How many of eight calls at the same moment were let in.
macro_rules! at_once {
    ($call:expr) => {{
        let all = tokio::join!($call, $call, $call, $call, $call, $call, $call, $call);
        [all.0, all.1, all.2, all.3, all.4, all.5, all.6, all.7].into_iter().filter(Result::is_ok).count()
    }};
}

#[test]
fn one_two_step_code_logs_in_once() {
    run(async {
        let rig = rig(&[]);
        let (_, secret, recovery) = turned_on(&rig).await;
        let now = code(&secret, &rig);
        assert_eq!(at_once!(attempt(&rig, &now)), 1);
        rig.pass(3600);
        assert_eq!(at_once!(attempt(&rig, recovery[0].expose())), 1);
    });
}

#[test]
fn one_refresh_token_gives_one_pair() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        assert!(at_once!(session::refresh(&rig.state, token.expose(), None)) <= 1);
    });
}

#[test]
fn one_reset_link_sets_one_password() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann@example.org", &[]).await;
        reset::forgot(&rig.state, "ann@example.org").expect("asked");
        settle().await;
        let link = rig.mails.code();
        let new = Secret::new("a new long password".into());
        assert_eq!(at_once!(reset::reset(&rig.state, &link, &new, None)), 1);
    });
}

#[test]
fn one_passkey_challenge_is_taken_once() {
    run(async {
        let rig = rig(&[]);
        let asked = crate::flows::passkeys::login_options(&rig.state, None).await.expect("challenge");
        let take = || async {
            let found = crate::flows::sign_up::take(&rig.state, &asked.challenge, Purpose::Login).await;
            found.ok().flatten().ok_or(())
        };
        assert_eq!(at_once!(take()), 1);
    });
}

#[test]
fn guesses_at_the_same_moment_from_one_address_are_counted() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let wrong = Secret::new("not the password".into());
        let right = Secret::new(PASSWORD.into());
        let guess = || sign_in::log_in(&rig.state, "ann", &wrong, "", Some("192.0.2.7"), None);
        for _ in 0..4 {
            assert_eq!(at_once!(guess()), 0);
        }
        // Then even the right password waits, from that address.
        let real = sign_in::log_in(&rig.state, "ann", &right, "", Some("192.0.2.7"), None).await;
        assert!(real.is_err());
    });
}
