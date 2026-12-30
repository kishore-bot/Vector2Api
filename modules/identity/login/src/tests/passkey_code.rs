//! A new passkey of an account with two-step login asks for the code too.

use super::helpers::{ORIGIN, PASSWORD, Rig, caller, rig, run};
use super::two_step::{attempt, code, turned_on};
use crate::crypto;
use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::passkeys::{Challenge, register, register_options};
use crate::flows::{sign_in, two_step};
use crate::secret::Secret;
use crate::store::Account;
use crate::web::request::{Asker, Request};

fn password() -> Secret {
    Secret::new(PASSWORD.into())
}

pub(super) async fn options(rig: &Rig, who: &Account, given: &str) -> Result<Challenge, Fault> {
    register_options(&rig.state, &caller(who), &password(), given, None).await
}

async fn refusal(rig: &Rig, who: &Account, given: &str) -> Option<Fault> {
    options(rig, who, given).await.err()
}

/// The answer of a device with attestation "none", which signs nothing.
pub(super) async fn add(rig: &Rig, who: &Account, asked: &Challenge, device: u8) -> Result<(), Fault> {
    let client = format!(
        "{{\"type\":\"webauthn.create\",\"challenge\":\"{}\",\"origin\":\"{ORIGIN}\"}}",
        asked.challenge
    );
    let mut data = crypto::sha256(b"example.org").to_vec();
    data.extend_from_slice(&[0x45, 0, 0, 0, 0]);
    data.extend_from_slice(&[0; 16]);
    data.extend_from_slice(&[0, 16]);
    data.extend_from_slice(&[device; 16]);
    // COSE: an Ed25519 key.
    data.extend_from_slice(&[0xa4, 0x01, 0x01, 0x03, 0x27, 0x20, 0x06, 0x21, 0x58, 0x20]);
    data.extend_from_slice(&[device; 32]);
    let mut attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
    attestation.push(u8::try_from(data.len()).expect("short"));
    attestation.extend_from_slice(&data);
    let (client, attestation) = (crypto::b64(client.as_bytes()), crypto::b64(&attestation));
    register(&rig.state, &caller(who), "phone", &client, &attestation).await.map(drop)
}

const NEEDED: Option<Fault> = Some(Fault::Forbidden(sign_in::CODE_NEEDED));
const FAILED: Option<Fault> = Some(Fault::Forbidden(FAILED_LOGIN));

#[test]
fn without_two_step_no_code_is_asked() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let asked = options(&rig, &ann, "").await.expect("challenge");
        assert_eq!(add(&rig, &ann, &asked, 1).await, Ok(()));
    });
}

#[test]
fn with_two_step_a_code_is_asked() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, _) = turned_on(&rig).await;
        assert_eq!(refusal(&rig, &ann, "").await, NEEDED);
        assert_eq!(refusal(&rig, &ann, "000000").await, FAILED);
        let asked = options(&rig, &ann, &code(&secret, &rig)).await.expect("challenge");
        assert_eq!(add(&rig, &ann, &asked, 1).await, Ok(()));
    });
}

#[test]
fn no_code_works_twice_here_either() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, codes) = turned_on(&rig).await;
        let now = code(&secret, &rig);
        options(&rig, &ann, &now).await.expect("first");
        assert_eq!(refusal(&rig, &ann, &now).await, FAILED, "the code again");
        assert!(attempt(&rig, &now).await.is_err(), "nor for a log-in");
        rig.pass(crate::rules::totp::PERIOD);
        let next = code(&secret, &rig);
        assert_eq!(attempt(&rig, &next).await, Ok(()));
        assert_eq!(refusal(&rig, &ann, &next).await, FAILED, "used by a log-in");
        options(&rig, &ann, codes[0].expose()).await.expect("recovery");
        assert_eq!(refusal(&rig, &ann, codes[0].expose()).await, FAILED, "the recovery code again");
    });
}

#[test]
fn wrong_codes_here_lock_the_log_in() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, _) = turned_on(&rig).await;
        for _ in 0..5 {
            assert_eq!(refusal(&rig, &ann, "000000").await, FAILED);
            assert_eq!(refusal(&rig, &ann, "").await, NEEDED);
        }
        assert_eq!(refusal(&rig, &ann, &code(&secret, &rig)).await, FAILED, "locked here");
        assert!(attempt(&rig, &code(&secret, &rig)).await.is_err(), "and at the log-in");
    });
}

#[test]
fn wrong_codes_at_the_log_in_lock_this_step() {
    run(async {
        let rig = rig(&[]);
        let (ann, secret, _) = turned_on(&rig).await;
        for _ in 0..5 {
            assert!(attempt(&rig, "000000").await.is_err());
            // Opens the lock of the password again: only the codes stay counted.
            drop(attempt(&rig, "").await);
        }
        assert_eq!(refusal(&rig, &ann, &code(&secret, &rig)).await, FAILED);
    });
}

#[test]
fn the_code_of_another_account_does_not_count() {
    run(async {
        let rig = rig(&[]);
        let (ann, _, _) = turned_on(&rig).await;
        let bob = rig.account("bob", &[]).await;
        let new = two_step::start(&rig.state, &caller(&bob), &password(), None).await.expect("secret");
        let secret = super::two_step::unbase32(new.secret.expose());
        let first = code(&secret, &rig);
        let codes = two_step::confirm(&rig.state, &caller(&bob), &first, None).await.expect("on");
        rig.pass(crate::rules::totp::PERIOD);
        assert_eq!(refusal(&rig, &ann, &code(&secret, &rig)).await, FAILED);
        assert_eq!(refusal(&rig, &ann, codes[0].expose()).await, FAILED);
        options(&rig, &bob, codes[0].expose()).await.expect("still good for bob");
    });
}

#[test]
fn a_challenge_without_a_code_ends_when_two_step_is_turned_on() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let asked = options(&rig, &ann, "").await.expect("challenge");
        let new = two_step::start(&rig.state, &caller(&ann), &password(), None).await.expect("secret");
        let first = code(&super::two_step::unbase32(new.secret.expose()), &rig);
        two_step::confirm(&rig.state, &caller(&ann), &first, None).await.expect("on");
        assert!(add(&rig, &ann, &asked, 1).await.is_err());
        assert!(rig.store.data().passkeys.is_empty());
    });
}

#[test]
fn a_challenge_ends_with_a_new_password() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let asked = options(&rig, &ann, "").await.expect("challenge");
        let next = Secret::new("another good password".into());
        sign_in::change_password(&rig.state, &caller(&ann), &password(), &next, "", None, None).await.expect("changed");
        assert!(add(&rig, &ann, &asked, 1).await.is_err());
    });
}

#[test]
fn the_route_takes_the_code_and_a_body_without_it() {
    run(async {
        let rig = rig(&[]);
        let bob = rig.account("bob", &[]).await;
        let (ann, _, codes) = turned_on(&rig).await;
        let send = |user: &Account, body: String| {
            let (rig, user) = (&rig, user.id.clone());
            async move {
                let request = Request {
                    method: "POST",
                    path: "/auth/passkeys/options",
                    query: "",
                    origin: None,
                    two_origins: false,
                    content_type: Some("application/json"),
                    refresh_cookie: None,
                    address: None,
                    proven: None,
                    asker: Some(Asker { tenant: "acme", user: &user, permissions: Vec::new(), limited: false }),
                    body: body.as_bytes(),
                };
                let answer = crate::web::answer(&rig.state, &request).await;
                (answer.status, String::from_utf8(answer.body.expect("body")).expect("text"))
            }
        };
        let plain = format!("{{\"password\":\"{PASSWORD}\"}}");
        assert_eq!(send(&bob, plain.clone()).await.0, 200, "as before");
        let (status, text) = send(&ann, plain).await;
        assert!(status == 403 && text.contains(sign_in::CODE_NEEDED), "{status} {text}");
        let with = format!("{{\"password\":\"{PASSWORD}\",\"code\":\"{}\"}}", codes[0].expose());
        assert_eq!(send(&ann, with).await.0, 200);
    });
}
