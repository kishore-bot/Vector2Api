//! One key of a key set (RFC 7517, RFC 7518, RFC 8037).

use aws_lc_rs::signature::{self, RsaPublicKeyComponents, UnparsedPublicKey};
use serde_json::{Map, Value};

use crate::alg::{Alg, Algs};
use crate::error::Setup;
use crate::jws::{decode, plain_kid};

const BROKEN: Setup = Setup("the provider's key set has a broken key. Check the keys that the issuer publishes");
/// RSA modulus: 2048 to 8192 bits.
const RSA_BYTES: std::ops::RangeInclusive<usize> = 256..=1024;

enum Material {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    P256(Vec<u8>),
    P384(Vec<u8>),
    Ed25519(Vec<u8>),
}

/// A public key that may check signatures.
pub(crate) struct Key {
    pub(crate) kid: Option<String>,
    /// The algorithms that this key may be used with.
    algs: Algs,
    material: Material,
}

impl Key {
    /// Reads one JWK. `Ok(None)`: a key for something else, or of a kind that is
    /// not supported. An RSA key under 2048 bits is not supported.
    pub(crate) fn read(jwk: &Map<String, Value>) -> Result<Option<Self>, Setup> {
        let text = |name: &str| match jwk.get(name) {
            None => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.as_str())),
            Some(_) => Err(BROKEN),
        };
        if text("use")?.is_some_and(|value| value != "sig") {
            return Ok(None);
        }
        if let Some(ops) = jwk.get("key_ops") {
            let ops = ops.as_array().ok_or(BROKEN)?;
            if ops.is_empty() || ops.iter().any(|op| op.as_str() != Some("verify")) {
                return Ok(None);
            }
        }
        let bytes = |name: &str| text(name)?.and_then(|value| decode(value.as_bytes())).ok_or(BROKEN);
        let (mut algs, material) = match (text("kty")?, text("crv")?) {
            (Some("RSA"), _) => {
                let (n, e) = (bytes("n")?, bytes("e")?);
                if !RSA_BYTES.contains(&n.len()) || n[0] == 0 || (n.len() == 256 && n[0] < 0x80) {
                    return Ok(None);
                }
                if e.is_empty() || e.len() > 5 || e[0] == 0 {
                    return Err(BROKEN);
                }
                let mut algs = Algs::NONE;
                for alg in [Alg::Rs256, Alg::Rs384, Alg::Rs512, Alg::Ps256, Alg::Ps384, Alg::Ps512] {
                    algs = algs.with(alg);
                }
                (algs, Material::Rsa { n, e })
            }
            (Some("EC"), Some("P-256")) => {
                let point = point(bytes("x")?, bytes("y")?, 32)?;
                (Algs::NONE.with(Alg::Es256), Material::P256(point))
            }
            (Some("EC"), Some("P-384")) => {
                let point = point(bytes("x")?, bytes("y")?, 48)?;
                (Algs::NONE.with(Alg::Es384), Material::P384(point))
            }
            (Some("OKP"), Some("Ed25519")) => {
                let x = bytes("x")?;
                if x.len() != 32 {
                    return Err(BROKEN);
                }
                (Algs::NONE.with(Alg::EdDsa), Material::Ed25519(x))
            }
            _ => return Ok(None),
        };
        // A key that names its algorithm is used with that one only.
        if let Some(name) = text("alg")? {
            match Alg::from_name(name) {
                Some(alg) if algs.has(alg) => algs = Algs::NONE.with(alg),
                _ => return Ok(None),
            }
        }
        let kid = match text("kid")? {
            None => None,
            Some(kid) if plain_kid(kid) => Some(kid.to_owned()),
            Some(_) => return Err(BROKEN),
        };
        Ok(Some(Self { kid, algs, material }))
    }

    pub(crate) fn serves(&self, alg: Alg) -> bool {
        self.algs.has(alg)
    }

    pub(crate) fn verifies(&self, alg: Alg, message: &[u8], sig: &[u8]) -> bool {
        if !self.serves(alg) {
            return false;
        }
        match (&self.material, alg) {
            (Material::Rsa { n, e }, _) => alg.rsa().is_some_and(|parameters| {
                sig.len() == n.len() && RsaPublicKeyComponents { n, e }.verify(parameters, message, sig).is_ok()
            }),
            (Material::P256(point), Alg::Es256) => {
                sig.len() == 64
                    && UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point).verify(message, sig).is_ok()
            }
            (Material::P384(point), Alg::Es384) => {
                sig.len() == 96
                    && UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_FIXED, point).verify(message, sig).is_ok()
            }
            (Material::Ed25519(x), Alg::EdDsa) => {
                sig.len() == 64 && UnparsedPublicKey::new(&signature::ED25519, x).verify(message, sig).is_ok()
            }
            _ => false,
        }
    }
}

/// The uncompressed point `04 x y`. The library checks that it is on the curve.
fn point(x: Vec<u8>, y: Vec<u8>, size: usize) -> Result<Vec<u8>, Setup> {
    if x.len() != size || y.len() != size {
        return Err(BROKEN);
    }
    Ok([&[4][..], &x, &y].concat())
}
