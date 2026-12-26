//! Passkeys, with the example of the Web Authentication specification. Its device
//! did not check the user (no UV flag), so the full login refuses it; the parts
//! are tested one by one.

use super::webauthn_vectors as v;
use crate::crypto::{self, unhex};
use crate::rules::webauthn::{self, Credential, Site};
use crate::rules::{cose, webauthn::auth_data};

fn bytes(hex: &str) -> Vec<u8> {
    unhex(hex).expect("hex")
}

#[test]
fn the_registration_of_the_specification_reads() {
    let attestation = bytes(v::ATTESTATION);
    let data = auth_data(&attestation).expect("attestation none");
    assert_eq!(data[..32], crypto::sha256(b"example.org"));
    let (id, algorithm, key) = webauthn::attested(data).expect("a key");
    assert_eq!(id, bytes(v::CREDENTIAL_ID));
    assert_eq!((algorithm, key.len()), (cose::ES256, 65));
}

#[test]
fn the_signature_of_the_specification_verifies() {
    let attestation = bytes(v::ATTESTATION);
    let (_, algorithm, key) = webauthn::attested(auth_data(&attestation).expect("data")).expect("key");
    let mut signed = bytes(v::AUTH_DATA);
    signed.extend_from_slice(&crypto::sha256(&bytes(v::GET_CLIENT_DATA)));
    assert!(cose::verify(algorithm, &key, &signed, &bytes(v::SIGNATURE)));
    signed[33] ^= 1;
    assert!(!cose::verify(algorithm, &key, &signed, &bytes(v::SIGNATURE)));
    assert!(!cose::verify(cose::EDDSA, &key, &signed, &bytes(v::SIGNATURE)));
}

#[test]
fn a_user_who_was_not_checked_is_refused() {
    assert!(webauthn::authenticator(&bytes(v::AUTH_DATA), "example.org").is_none());
}

/// An authenticator of our own, so the whole login can be checked.
struct Device {
    pair: aws_lc_rs::signature::Ed25519KeyPair,
}

impl Device {
    fn assert(&self, rp: &str, origin: &str, challenge: &str, counter: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let client = format!("{{\"type\":\"webauthn.get\",\"challenge\":\"{challenge}\",\"origin\":\"{origin}\"}}");
        let mut data = crypto::sha256(rp.as_bytes()).to_vec();
        data.push(0x05);
        data.extend_from_slice(&counter.to_be_bytes());
        let mut signed = data.clone();
        signed.extend_from_slice(&crypto::sha256(client.as_bytes()));
        let signature = self.pair.sign(&signed).as_ref().to_vec();
        (client.into_bytes(), data, signature)
    }
}

#[test]
fn the_site_the_origin_the_challenge_and_the_counter_are_checked() {
    use aws_lc_rs::signature::KeyPair as _;
    let device = Device { pair: aws_lc_rs::signature::Ed25519KeyPair::generate().expect("key") };
    let origins = ["https://example.org".to_owned()];
    let site = Site { rp_id: "example.org", origins: &origins };
    let stored = Credential {
        id: vec![1],
        algorithm: cose::EDDSA,
        public_key: device.pair.public_key().as_ref().to_vec(),
        counter: 5,
    };
    let check = |rp: &str, origin: &str, asked: &str, given: &str, counter| {
        let (client, data, signature) = device.assert(rp, origin, given, counter);
        webauthn::assertion(&client, &data, &signature, asked, &site, &stored)
    };
    assert_eq!(check("example.org", "https://example.org", "c", "c", 6), Some(6));
    assert_eq!(check("evil.org", "https://example.org", "c", "c", 6), None, "host");
    assert_eq!(check("example.org", "https://evil.org", "c", "c", 6), None, "origin");
    assert_eq!(check("example.org", "https://example.org", "c", "d", 6), None, "challenge");
    assert_eq!(check("example.org", "https://example.org", "c", "c", 5), None, "copied key");
}

#[test]
fn a_challenge_works_once() {
    super::helpers::run(async {
        let rig = super::helpers::rig(&[]);
        let asked = crate::flows::passkeys::login_options(&rig.state, None).await.expect("challenge");
        let purpose = crate::store::Purpose::Login;
        let take = || crate::flows::sign_up::take(&rig.state, &asked.challenge, purpose);
        assert!(take().await.expect("taken").is_some());
        assert!(take().await.expect("asked").is_none());
    });
}

#[test]
fn the_challenge_of_the_specification_is_read_from_the_client_data() {
    for (client, challenge) in [(v::REG_CLIENT_DATA, v::REG_CHALLENGE), (v::GET_CLIENT_DATA, v::GET_CHALLENGE)] {
        assert_eq!(webauthn::challenge_of(&bytes(client)), Some(crypto::b64(&bytes(challenge))));
    }
}
