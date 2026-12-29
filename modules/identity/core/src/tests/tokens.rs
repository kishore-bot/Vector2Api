//! The form of a token, its header, and the choice of algorithm and key.

use aws_lc_rs::hmac;
use serde_json::json;

use super::helpers::*;
use crate::{Alg, Algs, Refusal, Token};

#[test]
fn every_algorithm_of_the_list_that_a_key_allows() {
    let cases = [
        (Pair::rsa(), Alg::Rs256),
        (Pair::rsa(), Alg::Ps256),
        (Pair::p256(), Alg::Es256),
        (Pair::p384(), Alg::Es384),
        (Pair::ed(), Alg::EdDsa),
    ];
    for (pair, alg) in cases {
        let token = pair.signed(alg, "one", &claims());
        assert!(gate(vec![pair.jwk("one")]).verify(token.as_bytes(), NOW).is_ok(), "{}", alg.name());
    }
}

#[test]
fn none_and_hmac_are_always_refused() {
    let pair = Pair::rsa();
    let jwk = pair.jwk("one");
    let gate = gate(vec![jwk.clone()]);
    let body = b64(claims().to_string());
    let none = format!("{}.{body}.", b64(r#"{"alg":"none","kid":"one"}"#));
    assert!(Token::parse(none.as_bytes()).is_none());
    let none = format!("{}.{body}.AA", b64(r#"{"alg":"none","kid":"one"}"#));
    assert!(Token::parse(none.as_bytes()).is_none());

    // The public key of the provider used as an HMAC secret.
    let signed = format!("{}.{body}", b64(r#"{"alg":"HS256","kid":"one"}"#));
    for secret in [jwk["n"].as_str().expect("n").as_bytes().to_vec(), jwk.to_string().into_bytes()] {
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &secret), signed.as_bytes());
        let token = format!("{signed}.{}", b64(tag.as_ref()));
        assert_eq!(gate.verify(token.as_bytes(), NOW).map(|_| ()), Err(Refusal::Unauthenticated));
    }
}

#[test]
fn the_header_cannot_choose_another_kind_of_key() {
    let (rsa, ec) = (Pair::rsa(), Pair::p256());
    let es256_on_rsa = ec.signed(Alg::Es256, "one", &claims());
    assert!(gate(vec![rsa.jwk("one")]).verify(es256_on_rsa.as_bytes(), NOW).is_err());
    let rs256_on_ec = rsa.signed(Alg::Rs256, "one", &claims());
    assert!(gate(vec![ec.jwk("one")]).verify(rs256_on_ec.as_bytes(), NOW).is_err());

    // A key that names its algorithm takes no other one.
    let mut only_ps = rsa.jwk("one");
    only_ps["alg"] = json!("PS256");
    assert!(gate(vec![only_ps]).verify(rs256_on_ec.as_bytes(), NOW).is_err());
}

#[test]
fn the_settings_limit_the_algorithms() {
    let pair = Pair::rsa();
    let token = pair.signed(Alg::Ps256, "one", &claims());
    let mut only = verifier(policy(), store(vec![pair.jwk("one")]));
    only.algorithms = Algs::NONE.with(Alg::Rs256);
    let token = Token::parse(token.as_bytes()).expect("parses");
    assert_eq!(only.verify(&token, NOW).map(|_| ()), Err(Refusal::Unauthenticated));
}

#[test]
fn bad_headers_are_refused() {
    let pair = Pair::p256();
    let gate = gate(vec![pair.jwk("one")]);
    let body = claims().to_string();
    let good = pair.token(r#"{"alg":"ES256","kid":"one","typ":"at+jwt","cty":"x","b64":true}"#, &body);
    assert!(gate.verify(good.as_bytes(), NOW).is_ok());
    for header in [
        r#"{"alg":"ES256","kid":"one","crit":["exp"]}"#,
        r#"{"alg":"ES256","kid":"one","crit":null}"#,
        r#"{"alg":"ES256","kid":"one","jwk":{}}"#,
        r#"{"alg":"ES256","kid":"one","jku":"https://evil.example/k"}"#,
        r#"{"alg":"ES256","kid":"one","x5u":"https://evil.example/c"}"#,
        r#"{"alg":"ES256","kid":"one","x5c":[]}"#,
        r#"{"alg":"ES256","kid":"one","b64":false}"#,
        r#"{"alg":"ES256","kid":"one","typ":"dpop+jwt"}"#,
        r#"{"alg":"ES256","kid":1}"#,
        r#"{"alg":"ES256","kid":""}"#,
        r#"{"alg":"ES256","kid":"a\u0000"}"#,
        r#"{"alg":"ES256","kid":"two","kid":"one"}"#,
        r#"{"alg":"es256","kid":"one"}"#,
    ] {
        let token = pair.token(header, &body);
        assert!(gate.verify(token.as_bytes(), NOW).is_err(), "{header}");
    }
}

#[test]
fn bad_forms_are_refused() {
    let pair = Pair::p256();
    let gate = gate(vec![pair.jwk("one")]);
    let token = pair.signed(Alg::Es256, "one", &claims());
    let parts: Vec<&str> = token.split('.').collect();
    let mut other = claims();
    other["sub"] = json!("mallory");
    let changed = format!("{}.{}.{}", parts[0], b64(other.to_string()), parts[2]);
    for bad in [
        changed,
        format!("{token}."),
        format!("{token}.{}", parts[2]),
        format!("{token}="),
        format!(" {token}"),
        format!("{}.{}", parts[0], parts[1]),
        token.replace('.', ".."),
        String::new(),
    ] {
        assert!(gate.verify(bad.as_bytes(), NOW).is_err());
    }
    let mut large = claims();
    large["padding"] = json!("x".repeat(crate::MAX_TOKEN));
    let large = pair.signed(Alg::Es256, "one", &large);
    assert!(gate.verify(large.as_bytes(), NOW).is_err());
}

#[test]
fn a_name_twice_or_deep_nesting_is_refused() {
    let pair = Pair::p256();
    let gate = gate(vec![pair.jwk("one")]);
    let header = r#"{"alg":"ES256","kid":"one"}"#;
    let body = claims().to_string();
    let twice = body.replacen('{', r#"{"tenant":"red","#, 1);
    let escaped = body.replacen('{', r#"{"a":{"f":0,"\u0066":1},"#, 1);
    let deep = body.replacen('{', &format!(r#"{{"a":{}{},"#, "[".repeat(9), "]".repeat(9)), 1);
    for body in [twice, escaped, deep] {
        assert!(gate.verify(pair.token(header, &body).as_bytes(), NOW).is_err());
    }
}

#[test]
fn without_a_key_id_only_one_fitting_key_counts() {
    let (first, second) = (Pair::p256(), Pair::p256());
    let token = first.token(r#"{"alg":"ES256"}"#, &claims().to_string());
    assert!(gate(vec![first.jwk("one")]).verify(token.as_bytes(), NOW).is_ok());
    assert!(gate(vec![first.jwk("one"), second.jwk("two")]).verify(token.as_bytes(), NOW).is_err());
}
