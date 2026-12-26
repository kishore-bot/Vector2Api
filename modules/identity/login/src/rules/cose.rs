//! The public keys of passkeys (COSE, RFC 9052): ES256 and Ed25519.

use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, ED25519, UnparsedPublicKey, VerificationAlgorithm};

use crate::rules::cbor::Item;

pub(crate) const ES256: i64 = -7;
pub(crate) const EDDSA: i64 = -8;

/// The algorithm and the public key bytes of a COSE key.
pub(crate) fn public_key(key: &Item<'_>) -> Option<(i64, Vec<u8>)> {
    let number = |label| match key.label(label)? {
        Item::Int(value) => Some(*value),
        _ => None,
    };
    let bytes = |label| match key.label(label)? {
        Item::Bytes(value) if value.len() == 32 => Some(*value),
        _ => None,
    };
    let (kind, algorithm, curve) = (number(1)?, number(3)?, number(-1)?);
    let x = bytes(-2)?;
    match (kind, algorithm, curve) {
        (2, ES256, 1) => {
            let mut point = vec![4];
            point.extend_from_slice(x);
            point.extend_from_slice(bytes(-3)?);
            Some((ES256, point))
        }
        (1, EDDSA, 6) => Some((EDDSA, x.to_vec())),
        _ => None,
    }
}

/// Whether the key signed this message. The algorithm is the one of the stored key.
pub(crate) fn verify(algorithm: i64, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let algorithm: &'static dyn VerificationAlgorithm = match algorithm {
        ES256 => &ECDSA_P256_SHA256_ASN1,
        EDDSA => &ED25519,
        _ => return false,
    };
    UnparsedPublicKey::new(algorithm, public_key).verify(message, signature).is_ok()
}
