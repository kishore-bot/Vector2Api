//! Sign up, mail confirmation and "forgot password".

use super::helpers::{PASSWORD, Rig, rig, run, settle};
use crate::fault::Fault;
use crate::flows::{reset, sign_in, sign_up};
use crate::secret::Secret;

const MAIL: &str = "ann@example.org";

fn password(text: &str) -> Secret {
    Secret::new(text.into())
}

async fn attempt(rig: &Rig, given: &str) -> bool {
    sign_in::log_in(&rig.state, MAIL, &password(given), "", None, None).await.is_ok()
}

fn confirming() -> Rig {
    rig(&[("confirm_mail", true.into()), ("confirm_url", "https://example.org/confirm".into())])
}

#[test]
fn a_reset_link_works_once_and_ends_the_sessions() {
    run(async {
        let rig = rig(&[]);
        rig.account(MAIL, &[]).await;
        let token = rig.log_in(MAIL).await.refresh;
        reset::forgot(&rig.state, MAIL).expect("asked");
        settle().await;
        let code = rig.mails.code();
        assert!(!rig.store.data().codes.contains_key(&code), "only a hash is stored");
        reset::reset(&rig.state, &code, &password("short"), None).await.expect_err("weak");
        reset::reset(&rig.state, &code, &password("a new long password"), None).await.expect("set");
        reset::reset(&rig.state, &code, &password("yet another password"), None).await.expect_err("used");
        assert!(crate::flows::session::refresh(&rig.state, token.expose(), None).await.is_err());
        assert!(attempt(&rig, "a new long password").await);
    });
}

#[test]
fn forgot_says_the_same_for_every_name_and_limits_the_mails() {
    run(async {
        let rig = rig(&[]);
        rig.account(MAIL, &[]).await;
        reset::forgot(&rig.state, "nobody@example.org").expect("the same");
        reset::forgot(&rig.state, "no mail address").expect("the same");
        for _ in 0..6 {
            reset::forgot(&rig.state, MAIL).expect("asked");
            settle().await;
        }
        assert_eq!(rig.mails.all().len(), reset::MOST_LIVE as usize);
    });
}

#[test]
fn an_old_link_does_not_work() {
    run(async {
        let rig = rig(&[]);
        rig.account(MAIL, &[]).await;
        reset::forgot(&rig.state, MAIL).expect("asked");
        settle().await;
        rig.pass(1801);
        assert!(reset::reset(&rig.state, &rig.mails.code(), &password("a new long password"), None).await.is_err());
    });
}

#[test]
fn sign_up_by_mail_does_not_say_that_a_name_is_taken() {
    run(async {
        let rig = confirming();
        rig.account(MAIL, &[]).await;
        let taken = sign_up::sign_up(&rig.state, MAIL, &password(PASSWORD), None).await.expect("the same");
        let free = sign_up::sign_up(&rig.state, "new@example.org", &password(PASSWORD), None).await.expect("the same");
        assert!(taken.is_none() && free.is_none());
        settle().await;
        assert_eq!(rig.mails.all().len(), 2);
    });
}

#[test]
fn confirming_needs_the_code_and_the_password() {
    run(async {
        let rig = confirming();
        sign_up::sign_up(&rig.state, MAIL, &password(PASSWORD), None).await.expect("asked");
        settle().await;
        assert!(!attempt(&rig, PASSWORD).await, "not confirmed yet");
        let code = rig.mails.code();
        assert!(sign_up::confirm(&rig.state, &code, &password("somebody elses guess")).await.is_err());
        assert!(sign_up::confirm(&rig.state, &code, &password(PASSWORD)).await.is_err(), "used up");
        reset::forgot(&rig.state, MAIL).expect("asked");
        settle().await;
        reset::reset(&rig.state, &rig.mails.code(), &password("mine alone, this one"), None).await.expect("set");
        assert!(attempt(&rig, "mine alone, this one").await);
    });
}

#[test]
fn a_taken_address_gets_one_notice_a_day() {
    run(async {
        let rig = confirming();
        rig.account(MAIL, &[]).await;
        for _ in 0..4 {
            sign_up::sign_up(&rig.state, MAIL, &password(PASSWORD), None).await.expect("the same");
            settle().await;
        }
        assert_eq!(rig.mails.all().len(), 1);
    });
}

#[test]
fn a_reset_opens_the_lock_of_the_address_that_asks() {
    run(async {
        let rig = rig(&[]);
        rig.account(MAIL, &[]).await;
        let address = Some("192.0.2.3");
        let wrong = password("not the password");
        for _ in 0..5 {
            assert!(sign_in::log_in(&rig.state, MAIL, &wrong, "", address, None).await.is_err());
        }
        reset::forgot(&rig.state, MAIL).expect("asked");
        settle().await;
        let new = password("a new long password");
        reset::reset(&rig.state, &rig.mails.code(), &new, address).await.expect("set");
        assert!(sign_in::log_in(&rig.state, MAIL, &new, "", address, None).await.is_ok());
    });
}

#[test]
fn a_busy_server_uses_no_link_up() {
    run(async {
        let busy = Fault::Unavailable("Too many logins at once. Try again.");
        let rig = rig(&[]);
        rig.account(MAIL, &[]).await;
        reset::forgot(&rig.state, MAIL).expect("asked");
        settle().await;
        let (code, new) = (rig.mails.code(), password("a new long password"));
        rig.state.hashing.full(true);
        assert_eq!(reset::reset(&rig.state, &code, &new, None).await.err(), Some(busy.clone()));
        rig.state.hashing.full(false);
        reset::reset(&rig.state, &code, &new, None).await.expect("the same link");
        reset::reset(&rig.state, &code, &new, None).await.expect_err("used");

        let rig = confirming();
        sign_up::sign_up(&rig.state, MAIL, &password(PASSWORD), None).await.expect("asked");
        settle().await;
        let code = rig.mails.code();
        rig.state.hashing.full(true);
        assert_eq!(sign_up::confirm(&rig.state, &code, &password(PASSWORD)).await, Err(busy));
        rig.state.hashing.full(false);
        sign_up::confirm(&rig.state, &code, &password(PASSWORD)).await.expect("the same link");
    });
}
