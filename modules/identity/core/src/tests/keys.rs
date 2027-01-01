//! Key sets, their age, how often they are loaded, and the provider's addresses.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::helpers::*;
use crate::fetch::Schedule;
use crate::{Alg, Algs, Gate, KeySet, KeyStore, MIN_FORCED_GAP, Metadata, Refusal, Signer, Token, checked_url};

fn parse(keys: Value) -> bool {
    KeySet::parse(json!({ "keys": keys }).to_string().as_bytes()).is_ok()
}

#[test]
fn two_signing_keys_with_one_id_refuse_the_set() {
    let (first, second) = (Pair::p256(), Pair::p256());
    assert!(!parse(json!([first.jwk("one"), second.jwk("one")])));
    // A key for encryption with the same id is left out, not counted.
    let mut other = second.jwk("one");
    other["use"] = json!("enc");
    assert!(parse(json!([first.jwk("one"), other])));
}

#[test]
fn keys_for_other_uses_or_of_weak_kinds_are_not_used() {
    let pair = Pair::p256();
    for (name, value) in [
        ("use", json!("enc")),
        ("key_ops", json!(["encrypt"])),
        ("key_ops", json!(["verify", "encrypt"])),
        ("alg", json!("ECDH-ES")),
        ("crv", json!("P-521")),
        ("kty", json!("oct")),
    ] {
        let mut jwk = pair.jwk("one");
        jwk[name] = value;
        assert!(!parse(json!([jwk])), "{name}");
    }
    let small = json!({"kty": "RSA", "kid": "small", "n": b64([0xff; 128]), "e": "AQAB"});
    assert!(!parse(json!([small])), "1024 bits");
    let token = pair.signed(Alg::Es256, "one", &claims());
    let mut encryption = pair.jwk("one");
    encryption["use"] = json!("enc");
    let gate = gate(vec![encryption, Pair::p256().jwk("two")]);
    assert!(gate.verify(token.as_bytes(), NOW).is_err());
}

#[test]
fn size_and_count_limits() {
    let jwk = Pair::p256().jwk("one");
    let many: Vec<Value> = (0..65).map(|n| {
        let mut one = jwk.clone();
        one["kid"] = json!(n.to_string());
        one
    }).collect();
    assert!(!parse(json!(many)));
    assert!(KeySet::parse(&vec![b' '; 256 * 1024 + 1]).is_err());
    assert!(!parse(json!([])));
}

#[test]
fn no_keys_yet_and_keys_too_old_are_unavailable() {
    let pair = Pair::p256();
    let token = pair.signed(Alg::Es256, "one", &claims());
    let store = Arc::new(KeyStore::new(Duration::from_secs(900)));
    let gate = Gate::new(vec![verifier(policy(), store.clone())]);
    assert_eq!(gate.verify(token.as_bytes(), NOW).map(|_| ()), Err(Refusal::Unavailable));
    assert!(store.take_wanted());

    let start = Instant::now();
    store.install(set(vec![pair.jwk("one")]), None, start);
    assert!(gate.verify(token.as_bytes(), NOW).is_ok());
    // The provider is down: the old keys work for a limited time.
    assert!(store.current(start + Duration::from_secs(899)).is_ok());
    assert_eq!(store.current(start + Duration::from_secs(900)).err(), Some(Refusal::Unavailable));
}

#[test]
fn an_answer_is_kept_no_longer_than_the_token_or_a_minute() {
    let pair = Pair::p256();
    let gate = gate(vec![pair.jwk("one")]);
    let long = gate.verify(pair.signed(Alg::Es256, "one", &claims()).as_bytes(), NOW).expect("ok");
    assert_eq!(long.until, NOW + 60);
    let mut short = claims();
    short["exp"] = json!(NOW + 10);
    let short = gate.verify(pair.signed(Alg::Es256, "one", &short).as_bytes(), NOW).expect("ok");
    assert_eq!(short.until, NOW + 10);
}

#[test]
fn a_flood_of_unknown_ids_is_one_wish_and_loads_are_spaced() {
    let pair = Pair::p256();
    let store = store(vec![pair.jwk("one")]);
    let gate = Gate::new(vec![verifier(policy(), store.clone())]);
    for n in 0..1000 {
        let token = pair.signed(Alg::Es256, &format!("made-up-{n}"), &claims());
        assert_eq!(gate.verify(token.as_bytes(), NOW).map(|_| ()), Err(Refusal::Unauthenticated));
    }
    assert!(store.take_wanted());
    assert!(!store.take_wanted());

    let mut schedule = Schedule::new(Duration::from_secs(300));
    let start = Instant::now();
    assert_eq!(schedule.next(start, false), start);
    schedule.done(start, true);
    assert_eq!(schedule.next(start, false), start + Duration::from_secs(300));
    assert_eq!(schedule.next(start, true), start + MIN_FORCED_GAP);
}

#[test]
fn a_provider_that_is_down_is_asked_with_growing_pauses() {
    let mut schedule = Schedule::new(Duration::from_secs(300));
    let start = Instant::now();
    for pause in [1, 2, 4, 8, 16, 30, 30] {
        schedule.done(start, false);
        // A wish does not shorten the pause.
        assert_eq!(schedule.next(start, true), start + Duration::from_secs(pause));
    }
}

#[test]
fn discovery_must_name_the_configured_issuer() {
    let document = |issuer: &str, jwks: &str| {
        json!({"issuer": issuer, "jwks_uri": jwks, "authorization_response_iss_parameter_supported": true}).to_string()
    };
    let good = document(ISSUER, "https://keys.example/jwks");
    assert!(Metadata::parse(good.as_bytes(), ISSUER, false).expect("ok").iss_in_answer);
    let other = document("https://issuer.example/", "https://keys.example/jwks");
    assert!(Metadata::parse(other.as_bytes(), ISSUER, false).is_err());
    let plain = document(ISSUER, "http://keys.example/jwks");
    assert!(Metadata::parse(plain.as_bytes(), ISSUER, false).is_err());
}

#[test]
fn a_client_assertion_verifies_with_the_public_key() {
    let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("key");
    let der = pair.to_pkcs8v1().expect("der");
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(der.as_ref()));
    let signer = Signer::from_pem(&pem, Some("mine".into())).expect("signer");
    let token = signer.assertion("web", "https://issuer.example/token", NOW).expect("signed");
    let token = Token::parse(token.as_bytes()).expect("parses");
    let point = pair.public_key().as_ref();
    let jwk = json!({"kty": "EC", "crv": "P-256", "kid": "mine", "x": b64(&point[1..33]), "y": b64(&point[33..])});
    assert!(set(vec![jwk]).verifies(&token, Algs::ALL));
    assert!(Signer::from_pem("not a key", None).is_err());
}

#[test]
fn only_https_and_loopback_in_dev() {
    assert!(checked_url("https://a.example/k?x=1", false).is_ok());
    assert!(checked_url("http://127.0.0.1:8080/k", true).is_ok());
    assert!(checked_url("http://[::1]/k", true).is_ok());
    for bad in [
        "http://127.0.0.1/k",
        "ftp://a.example",
        "https://u:p@a.example",
        "https://a.example/#x",
        "https:///k",
    ] {
        assert!(checked_url(bad, false).is_err(), "{bad}");
    }
    assert!(checked_url("http://a.example", true).is_err());
    assert!(checked_url("http://[::1].a.example/k", true).is_err() && checked_url("https://[::1]x/k", false).is_err());
}
