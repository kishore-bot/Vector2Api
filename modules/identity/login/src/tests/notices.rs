//! The mail to the owner of an account when its login changes.

use super::helpers::{PASSWORD, Rig, caller, rig, rig_without_mail, run, settle};
use super::passkey_code::{add, options};
use super::two_step::{code, turned_on_as, unbase32};
use crate::flows::api_keys::{self, NewKey};
use crate::flows::notices::utc;
use crate::flows::{admin, passkeys, reset, sign_in, two_step};
use crate::secret::Secret;
use crate::store::Account;

const MAIL: &str = "ann@example.org";
const NEXT: &str = "another horse battery";

fn secret(text: &str) -> Secret {
    Secret::new(text.into())
}

/// The one mail that came since `before`. It is to the owner, says when, and what
/// to do.
async fn one(rig: &Rig, before: usize, what: &str) -> String {
    settle().await;
    let all = rig.mails.all();
    assert_eq!(all.len(), before + 1, "{what}: {all:?}");
    let (to, text) = all[before].clone();
    assert_eq!(to, MAIL);
    assert!(text.contains(what), "{what}: {text}");
    assert!(text.contains("2027-01-15"), "when: {text}");
    assert!(text.contains("If it was not you") || text.contains("If that was not you"), "{text}");
    text
}

async fn none(rig: &Rig, before: usize) {
    settle().await;
    assert_eq!(rig.mails.all().len(), before, "{:?}", rig.mails.all());
}

async fn make_key(rig: &Rig, who: &Account, password: &str, given: &str) -> Option<Secret> {
    let new = NewKey { name: "secret-name", permissions: &[], expires_in: "" };
    let made = api_keys::create(&rig.state, &caller(who), &secret(password), given, new, None).await;
    made.ok().map(|(key, _)| key)
}

async fn change(rig: &Rig, who: &Account, old: &str, given: &str) -> bool {
    let (old, new) = (secret(old), secret(NEXT));
    sign_in::change_password(&rig.state, &caller(who), &old, &new, given, None, None).await.is_ok()
}

#[test]
fn each_change_sends_one_mail_without_a_secret() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        let password = secret(PASSWORD);
        let started = two_step::start(&rig.state, &caller(&ann), &password, None).await.expect("secret");
        none(&rig, 0).await;
        let app = unbase32(started.secret.expose());
        let codes = two_step::confirm(&rig.state, &caller(&ann), &code(&app, &rig), None).await.expect("on");
        let mut texts = vec![one(&rig, 0, "Two-step login was switched on").await];

        let asked = options(&rig, &ann, codes[0].expose()).await.expect("challenge");
        none(&rig, 1).await;
        add(&rig, &ann, &asked, 1).await.expect("added");
        texts.push(one(&rig, 1, "A passkey was added").await);
        let id = rig.store.data().passkeys.keys().next().expect("one").clone();
        passkeys::remove(&rig.state, &caller(&ann), &id).await.expect("removed");
        texts.push(one(&rig, 2, "A passkey was removed").await);

        let key = make_key(&rig, &ann, PASSWORD, codes[1].expose()).await.expect("key");
        texts.push(one(&rig, 3, "An API key was made").await);
        assert!(change(&rig, &ann, PASSWORD, codes[2].expose()).await);
        texts.push(one(&rig, 4, "Your password was changed").await);
        let new = secret(NEXT);
        two_step::stop(&rig.state, &caller(&ann), &new, codes[3].expose(), None).await.expect("off");
        texts.push(one(&rig, 5, "Two-step login was switched off").await);

        for text in texts {
            let hidden = [PASSWORD, NEXT, key.expose(), started.secret.expose(), "secret-name", "phone", &id];
            assert!(hidden.iter().all(|h| !text.contains(h)), "{text}");
            assert!(codes.iter().all(|c| !text.contains(c.expose())), "{text}");
        }
    });
}

#[test]
fn an_admin_who_switches_two_step_off_sends_one_mail() {
    run(async {
        let rig = rig(&[]);
        let (ann, _, _) = turned_on_as(&rig, MAIL).await;
        settle().await;
        assert!(admin::stop_two_step(&rig.state, "other", &ann.id).await.is_err());
        none(&rig, 1).await;
        admin::stop_two_step(&rig.state, "acme", &ann.id).await.expect("off");
        one(&rig, 1, "An administrator switched two-step login off").await;
        admin::stop_two_step(&rig.state, "acme", &ann.id).await.expect("off already");
        none(&rig, 2).await;
    });
}

#[test]
fn a_refused_request_sends_nothing() {
    run(async {
        let rig = rig(&[]);
        let (ann, _, _) = turned_on_as(&rig, MAIL).await;
        settle().await;
        let password = secret(PASSWORD);
        assert!(make_key(&rig, &ann, PASSWORD, "").await.is_none());
        assert!(make_key(&rig, &ann, "not the password", "000000").await.is_none());
        assert!(!change(&rig, &ann, PASSWORD, "000000").await);
        assert!(two_step::stop(&rig.state, &caller(&ann), &password, "000000", None).await.is_err());
        assert!(passkeys::remove(&rig.state, &caller(&ann), "nothing").await.is_err());
        none(&rig, 1).await;
        let bea = rig.account("bea@example.org", &[]).await;
        two_step::stop(&rig.state, &caller(&bea), &password, "", None).await.expect("it was off");
        none(&rig, 1).await;
    });
}

#[test]
fn a_reset_always_sends_one_mail_and_says_when() {
    run(async {
        // Neither the setting nor the limit of a day stops it.
        let rig = rig(&[("change_mails", false.into())]);
        rig.account(MAIL, &[]).await;
        for round in 0..7 {
            reset::forgot(&rig.state, MAIL).expect("asked");
            settle().await;
            reset::reset(&rig.state, &rig.mails.code(), &secret(NEXT), None).await.expect("set");
            one(&rig, round * 2 + 1, "was changed with a reset link").await;
            rig.pass(3600);
        }
    });
}

#[test]
fn one_kind_of_change_sends_at_most_five_mails_a_day() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account(MAIL, &[]).await;
        for _ in 0..8 {
            make_key(&rig, &ann, PASSWORD, "").await.expect("key");
            settle().await;
        }
        assert_eq!(rig.mails.all().len(), 5);
        // Another kind of change is still told.
        assert!(change(&rig, &ann, PASSWORD, "").await);
        one(&rig, 5, "Your password was changed").await;
        rig.pass(86401);
        make_key(&rig, &ann, NEXT, "").await.expect("key");
        settle().await;
        assert_eq!(rig.mails.all().len(), 7);
    });
}

fn logged(rig: &Rig, id: &str) -> usize {
    let lines = rig.lines.lock().expect("lines");
    assert!(lines.iter().all(|line| !line.contains("ann")), "no name: {lines:?}");
    lines.iter().filter(|line| line.contains(id)).count()
}

#[test]
fn without_a_mail_address_or_without_mail_the_log_says_it() {
    run(async {
        for (rig, name) in [(rig(&[]), "ann"), (rig_without_mail(), MAIL)] {
            let ann = rig.account(name, &[]).await;
            make_key(&rig, &ann, PASSWORD, "").await.expect("key");
            none(&rig, 0).await;
            assert_eq!(logged(&rig, &ann.id), 1);
        }
    });
}

#[test]
fn change_mails_can_be_switched_off() {
    run(async {
        let rig = rig(&[("change_mails", false.into())]);
        let ann = rig.account(MAIL, &[]).await;
        make_key(&rig, &ann, PASSWORD, "").await.expect("key");
        assert!(change(&rig, &ann, PASSWORD, "").await);
        none(&rig, 0).await;
    });
}

#[test]
fn the_time_is_written_as_a_date() {
    assert_eq!(utc(0), "1970-01-01 00:00 UTC");
    assert_eq!(utc(1_800_000_000), "2027-01-15 08:00 UTC");
    assert_eq!(utc(951_868_799), "2000-02-29 23:59 UTC");
    assert_eq!(utc(1_709_251_200), "2024-03-01 00:00 UTC");
}
