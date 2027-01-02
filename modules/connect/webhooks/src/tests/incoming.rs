//! Incoming calls, with the vectors of 1.0.0.

use aws_lc_rs::hmac;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use v2_db_use::Time;

use crate::incoming::declare::Declared;
use crate::incoming::plan::{Hook, Source};
use crate::incoming::receive::{Answer, belongs, receive};
use crate::seal::Sealer;
use crate::incoming::scheme::{Encoding, Headers, Key, Own, Scheme};
use crate::incoming::shape;
use crate::repo::Sender;
use crate::sign;
use crate::tests::fake::{Fake, NOW, sealer, KEY};

const SECRET: &str = "whsec_new_0123456789abcdef";
const OLD: &str = "whsec_old_0123456789abcdef";
const BODY: &[u8] = br#"{"id":"evt_1","type":"paid","livemode":false,"data":{"amount":5,"currency":"eur"}}"#;
const STORED: &str = "00000000-0000-4000-8000-000000000001";
const STANDARD_SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";

fn seconds(at: Time) -> i64 {
    at.0 / 1_000_000
}

fn mac(secret: &[u8], message: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), message).as_ref().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn event_type() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string", "minLength": 0, "maxLength": 100},
            "data": {
                "type": "object",
                "properties": {"amount": {"type": "integer"}},
                "required": ["amount"],
                "additionalProperties": false
            }
        },
        "required": ["data"],
        "additionalProperties": false
    })
}

fn hook(scheme: Scheme, secrets: &[&str]) -> Hook {
    let key = |at: usize| secrets.get(at).map_or_else(Key::none, |one| Key::of(one.as_bytes().to_vec()));
    let source = match scheme {
        Scheme::Stored => Source::Stored,
        _ => Source::Fixed { keys: [key(0), key(1)], tenant: "acme".into() },
    };
    let declared = Declared {
        number: 0,
        name: "Billing.paid".into(),
        path: "/stripe".into(),
        sender: "stripe".into(),
        scheme,
        mail: false,
        kinds: Vec::new(),
        event: "event".into(),
        schema: event_type(),
        delivery: Some("delivery".into()),
        rate: "1200/minute".into(),
        needs_caller: false,
    };
    Hook { declared, source, tolerance: 300, max_body: 4096 }
}

fn headers(pairs: &[(&str, &str)]) -> Headers {
    let mut made = Headers::default();
    for (name, value) in pairs {
        made.add(name, value);
    }
    made
}

fn stripe(body: &[u8], secret: &str, at: i64) -> Headers {
    let signed = hex(&mac(secret.as_bytes(), &[format!("{at}.").as_bytes(), body].concat()));
    headers(&[("stripe-signature", &format!("t={at},v1={signed},v0=ab"))])
}

async fn ask(fake: &Fake, hook: &Hook, headers: &Headers, body: &[u8]) -> Answer {
    receive(fake, &sealer(), hook, "", headers, body, NOW).await.unwrap()
}

#[tokio::test]
async fn the_signature_is_over_the_exact_bytes_and_not_too_old() {
    let (fake, hook) = (Fake::default(), hook(Scheme::Stripe, &[SECRET]));
    let now = seconds(NOW);
    let good = stripe(BODY, SECRET, now);
    let mut changed = BODY.to_vec();
    changed.push(b' ');
    for (headers, body) in [
        (&good, changed.as_slice()),
        (&stripe(BODY, "another secret 0123456789", now), BODY),
        (&stripe(BODY, OLD, now), BODY),
        (&stripe(BODY, SECRET, now - 301), BODY),
        (&stripe(BODY, SECRET, now + 301), BODY),
        (&headers(&[]), BODY),
    ] {
        assert_eq!(ask(&fake, &hook, headers, body).await, Answer::Refused);
    }
    assert!(fake.taken.borrow().is_empty());
    assert_eq!(ask(&fake, &hook, &good, BODY).await, Answer::Taken);
    assert_eq!(ask(&fake, &hook, &good, BODY).await, Answer::Taken);
    assert_eq!(fake.taken.borrow().len(), 1, "a second call of an id runs nothing");
}

#[tokio::test]
async fn an_old_secret_works_and_the_stand_in_key_never_does() {
    let now = seconds(NOW);
    let both = hook(Scheme::Stripe, &[SECRET, OLD]);
    assert_eq!(ask(&Fake::default(), &both, &stripe(BODY, OLD, now), BODY).await, Answer::Taken);
    // Without an old secret a key of zeros stands in its place.
    let one = hook(Scheme::Stripe, &[SECRET]);
    let zeros = hex(&mac(&[0; 32], &[format!("{now}.").as_bytes(), BODY].concat()));
    let forged = headers(&[("stripe-signature", &format!("t={now},v1={zeros}"))]);
    assert_eq!(ask(&Fake::default(), &one, &forged, BODY).await, Answer::Refused);
}

/// The example of the GitHub documentation.
#[test]
fn github_signs_like_its_documentation() {
    let signature = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
    let keys = [Key::of(b"It's a Secret to Everybody".to_vec()), Key::none()];
    let given = headers(&[("x-hub-signature-256", signature)]);
    assert!(Scheme::GitHub.verify(&keys, &given, b"Hello, World!", 0, 300));
    assert!(!Scheme::GitHub.verify(&keys, &given, b"Hello, World", 0, 300));
}

#[tokio::test]
async fn github_does_not_sign_its_id_so_the_body_is_taken_once() {
    let (fake, hook) = (Fake::default(), hook(Scheme::GitHub, &[SECRET]));
    let signed = format!("sha256={}", hex(&mac(SECRET.as_bytes(), BODY)));
    let call = |id: &str| {
        headers(&[("x-hub-signature-256", &signed), ("x-github-delivery", id), ("x-github-event", "push")])
    };
    assert_eq!(ask(&fake, &hook, &call("one"), BODY).await, Answer::Taken);
    assert_eq!(ask(&fake, &hook, &call("two"), BODY).await, Answer::Taken);
    assert_eq!(fake.taken.borrow().len(), 1);
}

#[test]
fn standard_webhooks_signs_like_the_reference_library() {
    let keys = [Key::of(sign::key_of(STANDARD_SECRET).unwrap()), Key::none()];
    let given = headers(&[
        ("webhook-id", "msg_p5jXN8AQM9LWM0D4loKWxJek"),
        ("webhook-timestamp", "1614265330"),
        ("webhook-signature", "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE="),
    ]);
    let body = br#"{"test": 2432232314}"#;
    assert!(Scheme::Standard.verify(&keys, &given, body, 1_614_265_330, 300));
    assert!(!Scheme::Standard.verify(&keys, &given, body, 1_614_265_631, 300));
}

#[test]
fn an_own_sender_only_declares() {
    let own = |encoding| {
        Scheme::Hmac(Own {
            signature_header: "x-acme-signature".into(),
            timestamp_header: "x-timestamp".into(),
            prefix: "sha256=".into(),
            encoding,
            id_field: "id".into(),
            kind_field: "type".into(),
        })
    };
    let keys = [Key::of(SECRET.as_bytes().to_vec()), Key::none()];
    let tag = mac(SECRET.as_bytes(), &[b"100.".as_slice(), BODY].concat());
    for (encoding, text) in [(Encoding::Hex, hex(&tag)), (Encoding::Base64, STANDARD.encode(&tag))] {
        let signature = format!("sha256={text}");
        let given = headers(&[("x-acme-signature", &signature), ("x-timestamp", "100")]);
        assert!(own(encoding).verify(&keys, &given, BODY, 100, 300));
        assert!(!own(encoding).verify(&keys, &headers(&[("x-acme-signature", &signature)]), BODY, 100, 300));
    }
}

#[tokio::test]
async fn after_a_good_signature_the_event_is_checked() {
    let fake = Fake::default();
    let hook = hook(Scheme::Stripe, &[SECRET]);
    let now = seconds(NOW);
    for body in [b"[1]".as_slice(), b"{", br#"{"type":"x"}"#] {
        assert_eq!(ask(&fake, &hook, &stripe(body, SECRET, now), body).await, Answer::NotAnEvent);
    }
    let body = br#"{"id":"e","type":"x","data":{"amount":"five"}}"#;
    let wrong = ask(&fake, &hook, &stripe(body, SECRET, now), body).await;
    assert_eq!(wrong, Answer::Wrong("data.amount: has another type".into()));
    let large = vec![b' '; 5000];
    assert_eq!(ask(&fake, &hook, &headers(&[]), &large).await, Answer::TooLarge);
    assert!(fake.taken.borrow().is_empty());
}

#[tokio::test]
async fn another_kind_is_answered_and_not_stored() {
    let fake = Fake::default();
    let mut hook = hook(Scheme::Stripe, &[SECRET]);
    hook.declared.kinds = vec!["payment.paid".into()];
    // It does not fit the type either: the kind is looked at first.
    let body = br#"{"id":"e","type":"other"}"#;
    assert_eq!(ask(&fake, &hook, &stripe(body, SECRET, seconds(NOW)), body).await, Answer::Taken);
    assert!(fake.taken.borrow().is_empty());
}

#[tokio::test]
async fn a_stored_sender_has_its_own_secret_and_tenant() {
    let (fake, hook) = (Fake::default(), hook(Scheme::Stored, &[]));
    *fake.sender.borrow_mut() = Some(Sender {
        id: STORED.into(),
        tenant: "globex".into(),
        name: "shop".into(),
        secret: sealer().seal(STANDARD_SECRET, &belongs("globex", STORED)).unwrap(),
        old_secret: None,
        old_until: None,
    });
    let now = seconds(NOW);
    let key = sign::key_of(STANDARD_SECRET).unwrap();
    let signature = sign::header(&[key], "msg1", now, BODY);
    let stamp = now.to_string();
    let given = headers(&[("webhook-id", "msg1"), ("webhook-timestamp", &stamp), ("webhook-signature", &signature)]);
    let unknown = receive(&fake, &sealer(), &hook, "nobody", &given, BODY, NOW).await.unwrap();
    assert_eq!(unknown, Answer::Refused);
    let known = receive(&fake, &sealer(), &hook, STORED, &given, BODY, NOW).await.unwrap();
    assert_eq!(known, Answer::Taken);
    assert_eq!(fake.taken.borrow()[0].tenant, "globex");
    // With a new `data` and the key above as `previous_data`, a good call moves the secret.
    let changed = Sealer::new("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=", KEY).unwrap();
    receive(&fake, &changed, &hook, STORED, &given, BODY, NOW).await.unwrap();
    let moved = fake.sender.borrow().clone().unwrap().secret;
    let alone = Sealer::new("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=", "").unwrap();
    assert!(alone.open(&moved, &belongs("globex", STORED)).is_ok());
}

/// `int | str | None`, and an object or nothing.
#[test]
fn a_union_that_may_be_null_takes_its_members() {
    let union = json!({"anyOf": [{"anyOf": [{"type": "integer"}, {"type": "string"}]}, {"type": "null"}]});
    for value in [json!(1), json!("a"), json!(null)] {
        assert_eq!(shape::fit(&union, value.clone(), "a"), Ok(value));
    }
    assert!(shape::fit(&union, json!(true), "a").is_err());
    let object = json!({"anyOf": [event_type(), {"type": "null"}]});
    let pruned = shape::fit(&object, json!({"data": {"amount": 1, "extra": 2}, "more": 3}), "");
    assert_eq!(pruned, Ok(json!({"data": {"amount": 1}})));
}

#[tokio::test]
async fn only_fresh_signed_mime_is_queued_once() {
    let fake = Fake::default();
    let mut hook = hook(Scheme::Hmac(Own {
        signature_header: "x-signature".into(),
        timestamp_header: "x-timestamp".into(),
        prefix: "sha256=".into(),
        encoding: Encoding::Hex,
        id_field: "id".into(),
        kind_field: "type".into(),
    }), &[SECRET]);
    hook.declared.mail = true;
    hook.declared.schema = json!({
        "type": "object",
        "properties": {"text": {"type": "string"}, "automatic": {"type": "boolean"}},
        "required": ["text", "automatic"],
    });
    let body = |id: &str, raw: &str| json!({"id": id, "type": "mail", "raw": raw}).to_string();
    let now = seconds(NOW);
    let mail_headers = |body: &str, at: i64| {
        let signed = hex(&mac(SECRET.as_bytes(), &[format!("{at}.").as_bytes(), body.as_bytes()].concat()));
        headers(&[("x-signature", &format!("sha256={signed}")), ("x-timestamp", &at.to_string())])
    };
    let bad = body("malformed", "%%%");
    assert_eq!(ask(&fake, &hook, &headers(&[]), bad.as_bytes()).await, Answer::Refused);
    assert_eq!(ask(&fake, &hook, &mail_headers(&bad, now - 301), bad.as_bytes()).await, Answer::Refused);
    assert!(matches!(ask(&fake, &hook, &mail_headers(&bad, now), bad.as_bytes()).await, Answer::Wrong(_)));
    assert!(fake.taken.borrow().is_empty());
    let raw = STANDARD.encode("Subject: test\r\nAuto-Submitted: auto-replied\r\n\r\ncontent");
    for id in ["id-one", "id-one", "id-two"] {
        let payload = body(id, &raw);
        assert_eq!(ask(&fake, &hook, &mail_headers(&payload, now), payload.as_bytes()).await, Answer::Taken);
    }
    let held = fake.taken.borrow();
    assert_eq!(held.len(), 1);
    let stored: Value = serde_json::from_str(&held[0].body).unwrap();
    assert_eq!(stored, json!({"text": "content", "automatic": true}));
}
