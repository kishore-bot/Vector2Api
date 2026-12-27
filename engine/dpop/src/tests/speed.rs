//! The time of the check for one request. Run with `--release -- --ignored
//! --nocapture`; it prints and asserts nothing about time.

use std::time::Instant;

use super::checks::claims;
use crate::{Address, Class, ClientKey, Expect, LocalReplay, ReplayStore, check};

#[test]
#[ignore = "a measurement, not a check"]
fn time_of_one_check() {
    const PROOFS: usize = 2000;
    let key = ClientKey::new().unwrap();
    let jkt = key.thumbprint();
    let origins = vec!["https://api.example.com".to_owned()];
    let request = claims("https://api.example.com/orders");
    let proofs: Vec<String> = (0..PROOFS).map(|_| key.proof(&request).unwrap()).collect();
    let store = LocalReplay::default();
    let expect = Expect {
        method: "GET",
        address: Address::Public(&origins),
        path: "/orders",
        token: request.token,
        bound: Some(&jkt),
        now: request.now,
        nonce: None,
    };
    let start = Instant::now();
    for proof in &proofs {
        let accepted = check(proof.as_bytes(), &expect).unwrap();
        store.once(Class::Caller, &accepted.once, accepted.until, expect.now).unwrap();
    }
    println!("one DPoP check with replay store: {:?}", start.elapsed() / PROOFS as u32);
}
