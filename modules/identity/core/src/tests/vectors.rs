//! The official examples: each one verifies, and fails when one byte changes.

use serde_json::Value;

use super::helpers::set;
use crate::{Alg, Algs, Token};

fn vector(name: &str) -> (String, Value) {
    let all: Value = serde_json::from_str(include_str!("vectors.json")).expect("vectors.json");
    let one = &all[name];
    (one["jws"].as_str().expect("jws").to_owned(), one["jwk"].clone())
}

fn check(name: &str, alg: Alg) {
    let (jws, jwk) = vector(name);
    let keys = set(vec![jwk]);
    let token = Token::parse(jws.as_bytes()).expect("parses");
    assert!(keys.verifies(&token, Algs::NONE.with(alg)), "{name}");
    assert!(!keys.verifies(&token, Algs::NONE), "{name} without an allowed algorithm");

    let mut changed = jws.into_bytes();
    let at = changed.iter().position(|&b| b == b'.').expect("dot") + 3;
    changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
    if let Some(token) = Token::parse(&changed) {
        assert!(!keys.verifies(&token, Algs::ALL), "{name} with a changed payload");
    }
}

#[test]
fn rfc_7515_rs256_and_es256() {
    check("rfc7515_a2", Alg::Rs256);
    check("rfc7515_a3", Alg::Es256);
}

#[test]
fn rfc_7520_rs256_and_ps384() {
    check("rfc7520_4_1", Alg::Rs256);
    check("rfc7520_4_2", Alg::Ps384);
}

#[test]
fn rfc_8037_ed25519() {
    check("rfc8037_a4", Alg::EdDsa);
}

#[test]
fn rfc_7520_es512_is_refused() {
    let (jws, _) = vector("rfc7520_4_3");
    assert!(Token::parse(jws.as_bytes()).is_none(), "ES512 is not allowed");
}
