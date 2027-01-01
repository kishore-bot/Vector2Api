//! A ledger in memory, a facilitator that answers from a list, and a method that
//! counts its runs. No real facilitator, chain or network.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use v2_sdk::{Error, Val};

use crate::ap2::Key;
use crate::repo::{Claim, Claimed, Facilitator, Ledger, Ran, Runner, Settled, State, Stored, Verified};
use crate::settings::PaySettings;
use crate::wire;
use crate::work::Method;

/// Addresses that belong to nobody.
pub(crate) const PAY_TO: &str = "0x2222222222222222222222222222222222222222";
pub(crate) const ASSET: &str = "0x1111111111111111111111111111111111111111";
pub(crate) const FROM: &str = "0x3333333333333333333333333333333333333333";

pub(crate) fn pairs(network: &str, flavor: &str, facilitator: &str) -> Vec<(String, Val)> {
    [
        ("flavor", flavor),
        ("network", network),
        ("asset", ASSET),
        ("pay_to", PAY_TO),
        ("token_name", "Test"),
        ("token_version", "1"),
        ("facilitator", facilitator),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), Val::from(value)))
    .collect()
}

pub(crate) fn settings() -> PaySettings {
    PaySettings::from_pairs(pairs("eip155:84532", "dev", "https://facilitator.invalid")).expect("good settings")
}

pub(crate) fn method() -> Method {
    Method { units: 10_000, allow: String::new() }
}

pub(crate) fn payment(value: &str, to: &str, nonce: u8) -> String {
    payment_until(value, to, nonce, "99999999999")
}

pub(crate) fn payment_until(value: &str, to: &str, nonce: u8, before: &str) -> String {
    let terms = wire::terms(&settings(), 10_000);
    let payload: Value = json!({
        "x402Version": 2,
        "accepted": terms,
        "payload": {
            "signature": format!("0x{}", "ab".repeat(65)),
            "authorization": {
                "from": FROM, "to": to, "value": value,
                "validAfter": "0", "validBefore": before,
                "nonce": format!("0x{}", format!("{nonce:02x}").repeat(32)),
            },
        },
    });
    wire::encode(&payload)
}

#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) rows: RefCell<HashMap<String, Stored>>,
    pub(crate) mandates: RefCell<Vec<String>>,
    /// The next `find` sees nothing, as when a copy of the request stores first.
    pub(crate) late: Cell<bool>,
    /// The next claim meets another row's mandate.
    pub(crate) mandate_taken: Cell<bool>,
    /// The next write of this state is lost, as in a crash.
    pub(crate) crash: Cell<Option<State>>,
}

impl Ledger for Fake {
    async fn claim(&self, claim: &Claim) -> Result<Claimed, Error> {
        if self.mandate_taken.replace(false) {
            return Ok(Claimed::MandateUsed);
        }
        if let Some(stored) = self.rows.borrow().get(&claim.id) {
            return Ok(Claimed::Seen(stored.clone()));
        }
        if let Some(mandate) = &claim.mandate {
            if self.mandates.borrow().contains(mandate) {
                return Ok(Claimed::MandateUsed);
            }
            self.mandates.borrow_mut().push(mandate.clone());
        }
        let stored = Stored {
            binding: claim.binding.clone(),
            state: State::Claimed,
            status: 0,
            answer: None,
            receipt: None,
        };
        self.rows.borrow_mut().insert(claim.id.clone(), stored);
        Ok(Claimed::New)
    }

    async fn find(&self, id: &str) -> Result<Option<Stored>, Error> {
        if self.late.replace(false) {
            return Ok(None);
        }
        Ok(self.rows.borrow().get(id).cloned())
    }

    async fn release(&self, id: &str) -> Result<(), Error> {
        self.rows.borrow_mut().remove(id);
        Ok(())
    }

    async fn answered(&self, id: &str, status: i64, answer: Option<&str>) -> Result<(), Error> {
        let mut rows = self.rows.borrow_mut();
        let row = rows.get_mut(id).ok_or_else(|| Error::failed("internal", "gone"))?;
        (row.state, row.status, row.answer) = (State::Ran, status, answer.map(str::to_owned));
        Ok(())
    }

    async fn state(&self, id: &str, state: State, receipt: Option<&str>) -> Result<(), Error> {
        if self.crash.get() == Some(state) {
            return Err(Error::failed("internal", "crash"));
        }
        let mut rows = self.rows.borrow_mut();
        let row = rows.get_mut(id).ok_or_else(|| Error::failed("internal", "gone"))?;
        (row.state, row.receipt) = (state, receipt.map(str::to_owned));
        Ok(())
    }
}

/// What `/settle` says next.
#[derive(Clone, Copy, Default)]
pub(crate) enum Says {
    #[default]
    Yes,
    No,
    Nothing,
}

#[derive(Default)]
pub(crate) struct FakeNet {
    pub(crate) says: Cell<Says>,
    pub(crate) down: Cell<bool>,
    /// `/verify` says that the nonce is used.
    pub(crate) used: Cell<bool>,
    pub(crate) settles: Cell<u32>,
}

impl Facilitator for FakeNet {
    async fn verify(&self, _body: &str) -> Result<Verified, ()> {
        if self.down.get() {
            return Err(());
        }
        Ok(if self.used.get() { Verified::No("invalid_transaction_state".into()) } else { Verified::Yes })
    }

    async fn settle(&self, _body: &str) -> Settled {
        self.settles.set(self.settles.get() + 1);
        match self.says.get() {
            Says::Yes => Settled::Yes { transaction: "0xabc".into() },
            Says::No => Settled::No("insufficient_funds".into()),
            Says::Nothing => Settled::Unknown,
        }
    }
}

#[derive(Default)]
pub(crate) struct Method1 {
    pub(crate) runs: Cell<u32>,
    pub(crate) status: Cell<i64>,
}

impl Runner for Method1 {
    async fn run(&self, _input: &[u8]) -> Ran {
        self.runs.set(self.runs.get() + 1);
        let status = if self.status.get() == 0 { 200 } else { self.status.get() };
        Ran::Done(status, br#""made""#.to_vec())
    }
}

/// A new key pair for mandates, and its public half as the module reads it.
pub(crate) fn signer() -> (EcdsaKeyPair, Key) {
    let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("a key");
    let mut der = vec![
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
        0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    der.extend_from_slice(pair.public_key().as_ref());
    let pem = format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", STANDARD.encode(der));
    let key = Key::from_pem(&pem).expect("a public key");
    (pair, key)
}

/// A compact ES256 token with these claims.
pub(crate) fn sign(pair: &EcdsaKeyPair, claims: &Value) -> String {
    sign_text(pair, &claims.to_string())
}

/// As `sign`, for claims that a `Value` cannot hold.
pub(crate) fn sign_text(pair: &EcdsaKeyPair, claims: &str) -> String {
    let part = |text: String| URL_SAFE_NO_PAD.encode(text);
    let signed = format!("{}.{}", part(json!({"alg": "ES256"}).to_string()), part(claims.to_owned()));
    let signature = pair.sign(&SystemRandom::new(), signed.as_bytes()).expect("signed");
    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()))
}
