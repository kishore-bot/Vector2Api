//! Test keys and tokens, signed with keys that are made for the run.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, EcdsaSigningAlgorithm,
    Ed25519KeyPair, KeyPair, RSA_PKCS1_SHA256, RSA_PSS_SHA256, RsaEncoding, RsaKeyPair,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use crate::{Alg, Algs, ClaimName, Gate, KeySet, KeyStore, Policy, TenantRule, Verifier};

pub(super) const NOW: u64 = 1_800_000_000;
pub(super) const ISSUER: &str = "https://issuer.example";
pub(super) const AUDIENCE: &str = "orders";

pub(super) fn b64(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) enum Pair {
    Rsa(RsaKeyPair),
    Ec(EcdsaKeyPair),
    Ed(Ed25519KeyPair),
}

impl Pair {
    pub(super) fn rsa() -> Self {
        Self::Rsa(RsaKeyPair::generate(KeySize::Rsa2048).expect("rsa key"))
    }

    fn ec(alg: &'static EcdsaSigningAlgorithm) -> Self {
        Self::Ec(EcdsaKeyPair::generate(alg).expect("ec key"))
    }

    pub(super) fn p256() -> Self {
        Self::ec(&ECDSA_P256_SHA256_FIXED_SIGNING)
    }

    pub(super) fn p384() -> Self {
        Self::ec(&ECDSA_P384_SHA384_FIXED_SIGNING)
    }

    pub(super) fn ed() -> Self {
        Self::Ed(Ed25519KeyPair::generate().expect("ed key"))
    }

    pub(super) fn jwk(&self, kid: &str) -> Value {
        match self {
            Self::Rsa(pair) => {
                let public = pair.public_key();
                json!({"kty": "RSA", "kid": kid, "use": "sig",
                    "n": b64(public.modulus().big_endian_without_leading_zero()),
                    "e": b64(public.exponent().big_endian_without_leading_zero())})
            }
            Self::Ec(pair) => {
                let point = pair.public_key().as_ref();
                let half = (point.len() - 1) / 2;
                let curve = if half == 32 { "P-256" } else { "P-384" };
                json!({"kty": "EC", "kid": kid, "crv": curve,
                    "x": b64(&point[1..=half]), "y": b64(&point[half + 1..])})
            }
            Self::Ed(pair) => {
                json!({"kty": "OKP", "kid": kid, "crv": "Ed25519", "x": b64(pair.public_key().as_ref())})
            }
        }
    }

    fn sign(&self, pss: bool, message: &[u8]) -> Vec<u8> {
        let random = SystemRandom::new();
        match self {
            Self::Rsa(pair) => {
                let padding: &'static dyn RsaEncoding = if pss { &RSA_PSS_SHA256 } else { &RSA_PKCS1_SHA256 };
                let mut out = vec![0; pair.public_modulus_len()];
                pair.sign(padding, &random, message, &mut out).expect("sign");
                out
            }
            Self::Ec(pair) => pair.sign(&random, message).expect("sign").as_ref().to_vec(),
            Self::Ed(pair) => pair.sign(message).as_ref().to_vec(),
        }
    }

    /// A token with exactly these header and payload texts.
    pub(super) fn token(&self, header: &str, payload: &str) -> String {
        let signed = format!("{}.{}", b64(header), b64(payload));
        let signature = self.sign(header.contains("\"PS256\""), signed.as_bytes());
        format!("{signed}.{}", b64(signature))
    }

    pub(super) fn signed(&self, alg: Alg, kid: &str, claims: &Value) -> String {
        self.token(&json!({"alg": alg.name(), "kid": kid}).to_string(), &claims.to_string())
    }
}

pub(super) fn set(keys: Vec<Value>) -> KeySet {
    KeySet::parse(json!({ "keys": keys }).to_string().as_bytes()).expect("a good key set")
}

pub(super) fn claims() -> Value {
    json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "alice", "tenant": "blue",
        "iat": NOW - 5, "nbf": NOW - 5, "exp": NOW + 300})
}

pub(super) fn policy() -> Policy {
    Policy {
        issuer: ISSUER.into(),
        audiences: vec![AUDIENCE.into()],
        client_id: None,
        parties: Vec::new(),
        leeway: 0,
        tenant: TenantRule::Claim { name: ClaimName::flat("tenant"), only: Vec::new() },
        user: ClaimName::flat("sub"),
        permissions: ClaimName::flat("permissions"),
        user_prefix: String::new(),
        require_email_verified: true,
    }
}

pub(super) fn store(keys: Vec<Value>) -> Arc<KeyStore> {
    let store = Arc::new(KeyStore::new(Duration::from_secs(900)));
    store.install(set(keys), None, Instant::now());
    store
}

pub(super) fn verifier(policy: Policy, keys: Arc<KeyStore>) -> Verifier {
    Verifier { policy, algorithms: Algs::ALL, keys }
}

pub(super) fn gate(keys: Vec<Value>) -> Gate {
    Gate::new(vec![verifier(policy(), store(keys))])
}
