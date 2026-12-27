//! The requests of Twilio and Firebase, and what their answers mean.

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::server::{Server, start, start_untrusted};
use crate::gateways::{FirebaseSettings, Secret, TwilioSettings};
use crate::provider::{Firebase, Message, Outcome, Provider, Twilio};

const SID: &str = "AC00000000000000000000000000000000";
pub(crate) const TO: &str = "+15005550006";

pub(crate) fn twilio(url: &str) -> Twilio {
    let token = Secret("the-token".to_owned());
    let settings = TwilioSettings { account: SID.into(), token, sender: "+15005550001".into(), url: url.into() };
    Twilio::new(settings).unwrap()
}

fn text(to: &'static str) -> Message<'static> {
    Message { to, title: "", body: "hello & bye" }
}

#[tokio::test]
async fn the_twilio_request() {
    let server = start(&[(201, r#"{"sid":"SM1"}"#)]).await;
    assert_eq!(twilio(&server.url).send(text(TO)).await, Outcome::Sent);
    let seen = server.seen.lock().unwrap();
    let (path, authorization, body) = &seen[0];
    assert_eq!(path, &format!("/2010-04-01/Accounts/{SID}/Messages.json"));
    let key = STANDARD.decode(authorization.strip_prefix("Basic ").unwrap()).unwrap();
    assert_eq!(key, format!("{SID}:the-token").into_bytes());
    assert_eq!(body, "To=%2B15005550006&From=%2B15005550001&Body=hello%20%26%20bye");
}

#[tokio::test]
async fn what_an_answer_of_twilio_means() {
    let cases = [
        (400, r#"{"code":21211,"message":"+15005550006 is bad"}"#, Outcome::Refused("bad_number")),
        (400, r#"{"code":21610}"#, Outcome::Refused("unsubscribed")),
        (400, r#"{"code":21602}"#, Outcome::Failed),
        (401, "{}", Outcome::Failed),
        (404, "{}", Outcome::Failed),
        (429, "{}", Outcome::Later),
        (500, "{}", Outcome::Unknown),
        (503, "{}", Outcome::Unknown),
        // The request was read and no answer came.
        (0, "", Outcome::Unknown),
    ];
    for (status, body, expected) in cases {
        let server = start(&[(status, body)]).await;
        assert_eq!(twilio(&server.url).send(text(TO)).await, expected, "{status} {body}");
        assert_eq!(server.seen.lock().unwrap().len(), 1);
    }
    // Nobody listens: surely not sent.
    assert_eq!(twilio("http://127.0.0.1:1").send(text(TO)).await, Outcome::Later);
}

#[tokio::test]
async fn an_untrusted_certificate_gets_no_request() {
    let server = start_untrusted().await;
    assert_eq!(twilio(&server.url).send(text(TO)).await, Outcome::Later);
    assert!(server.seen.lock().unwrap().is_empty());
}

fn key_pair() -> (KeyPair, String) {
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&pair).unwrap();
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(der.as_ref()));
    (pair, pem)
}

fn firebase(server: &Server, pem: &str) -> Firebase {
    Firebase::new(FirebaseSettings {
        project: "acme-app".into(),
        email: "a@acme.iam.gserviceaccount.com".into(),
        key: Secret(pem.to_owned()),
        url: server.url.clone(),
        token_url: format!("{}/token", server.url),
    })
    .unwrap()
}

fn push(to: &'static str) -> Message<'static> {
    Message { to, title: "Hi", body: "There" }
}

const TOKEN: &str = r#"{"access_token":"at","expires_in":3600}"#;

#[tokio::test]
async fn the_firebase_requests_and_one_token_for_two_sends() {
    let (pair, pem) = key_pair();
    let server = start(&[(200, TOKEN), (200, "{}"), (200, "{}")]).await;
    let provider = firebase(&server, &pem);
    let both = tokio::join!(provider.send(push("dev:abc-1")), provider.send(push("dev2")));
    assert_eq!(both, (Outcome::Sent, Outcome::Sent));
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].0, "/token");
    let assertion = seen[0].2.split_once("assertion=").unwrap().1;
    let [head, claims, signature]: [&str; 3] = assertion.split('.').collect::<Vec<_>>().try_into().unwrap();
    let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pair.public_key().as_ref());
    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
    public.verify(format!("{head}.{claims}").as_bytes(), &signature).unwrap();
    let claims: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
    assert_eq!(claims["aud"], format!("{}/token", server.url));
    assert_eq!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(), 3600);
    assert_eq!(seen[1].0, "/v1/projects/acme-app/messages:send");
    assert_eq!(seen[1].1, "Bearer at");
    let body: serde_json::Value = serde_json::from_str(&seen[1].2).unwrap();
    assert_eq!(body["message"]["notification"]["title"], "Hi");
}

#[tokio::test]
async fn a_token_is_renewed_before_it_ends_and_after_a_401() {
    let (_, pem) = key_pair();
    let short = r#"{"access_token":"at","expires_in":60}"#;
    let server = start(&[(200, short), (200, "{}"), (200, TOKEN), (401, "{}"), (200, TOKEN), (200, "{}")]).await;
    let provider = firebase(&server, &pem);
    assert_eq!(provider.send(push("a")).await, Outcome::Sent);
    assert_eq!(provider.send(push("a")).await, Outcome::Later);
    assert_eq!(provider.send(push("a")).await, Outcome::Sent);
    let tokens = server.seen.lock().unwrap().iter().filter(|seen| seen.0 == "/token").count();
    assert_eq!(tokens, 3);
}

#[tokio::test]
async fn what_an_answer_of_firebase_means() {
    let (_, pem) = key_pair();
    let gone = r#"{"error":{"details":[{"errorCode":"UNREGISTERED"}]}}"#;
    let malformed = r#"{"error":{"details":[{"errorCode":"INVALID_ARGUMENT"},
        {"fieldViolations":[{"field":"message.token"}]}]}}"#;
    let payload = r#"{"error":{"details":[{"errorCode":"INVALID_ARGUMENT"},
        {"fieldViolations":[{"field":"message.notification.title"}]}]}}"#;
    let cases = [
        (404, gone, Outcome::Refused("unregistered")),
        (400, malformed, Outcome::Refused("bad_token")),
        (400, payload, Outcome::Failed),
        // A wrong project: no token of a device may be called dead.
        (404, "{}", Outcome::Failed),
        (403, r#"{"error":{"details":[{"errorCode":"SENDER_ID_MISMATCH"}]}}"#, Outcome::Failed),
        (429, "{}", Outcome::Later),
        (503, "{}", Outcome::Later),
        (500, "{}", Outcome::Unknown),
        (0, "", Outcome::Unknown),
    ];
    for (status, body, expected) in cases {
        let server = start(&[(200, TOKEN), (status, body)]).await;
        assert_eq!(firebase(&server, &pem).send(push("a")).await, expected, "{status} {body}");
    }
    // No token, no message.
    let server = start(&[(400, r#"{"error":"invalid_grant"}"#)]).await;
    assert_eq!(firebase(&server, &pem).send(push("a")).await, Outcome::Later);
    assert_eq!(server.seen.lock().unwrap().len(), 1);
}
