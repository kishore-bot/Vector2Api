//! A narrow profile of the AP2 payment mandate (specification 0.2 as the pages of
//! ap2-protocol.org gave it on 27 December 2026): a compact ES256 token with
//! `vct` = `mandate.payment.1`, `exp`, `transaction_id` (the digest of the
//! checkout of this call) and `payment_amount`. SD-JWT disclosures, key binding
//! and receipts are not implemented, so a token with `~` is refused.

use std::collections::BTreeMap;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::Value;
use serde_json::value::RawValue;
use v2_sdk::Error;

use crate::errors::invalid;
use crate::settings::PaySettings;
use crate::wire::hex_digest;

pub(crate) const VCT: &str = "mandate.payment.1";
const MAX_TOKEN: usize = 8 * 1024;
/// The fixed start of the DER form of a P-256 public key, before the 65-byte point.
const SPKI: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
    0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// The public key that mandates are signed with.
#[derive(Clone)]
pub(crate) struct Key(Vec<u8>);

impl Key {
    /// Reads a PEM `PUBLIC KEY` of the curve P-256.
    pub(crate) fn from_pem(pem: &str) -> Result<Self, Error> {
        let wrong = || invalid("set [payments] ap2_key to a PEM public key of the curve P-256");
        let body: String = pem.lines().map(str::trim).filter(|line| !line.starts_with("-----")).collect();
        let der = STANDARD.decode(body).map_err(|_| wrong())?;
        let point = der.strip_prefix(&SPKI).filter(|point| point.len() == 65 && point[0] == 4);
        point.map(|point| Self(point.to_vec())).ok_or_else(wrong)
    }
}

/// The `transaction_id` of the checkout that this call asks for.
pub(crate) fn checkout_id(settings: &PaySettings, operation: &str, units: u128) -> String {
    let quote = |text: &str| Value::from(text).to_string();
    let text = format!(
        "{{\"amount\":{},\"asset\":{},\"network\":{},\"operation\":{},\"payTo\":{}}}",
        quote(&units.to_string()),
        quote(&settings.asset),
        quote(&settings.network),
        quote(operation),
        quote(&settings.pay_to),
    );
    URL_SAFE_NO_PAD.encode(digest(&SHA256, text.as_bytes()))
}

/// `payment_amount.amount` of the claims as it stands in the token: a `Value`
/// keeps a number past 64 bits only roughly.
fn amount(body: &str) -> Option<u128> {
    let bytes = URL_SAFE_NO_PAD.decode(body).ok()?;
    let object = |text: &str| serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(text).ok();
    let claims = object(std::str::from_utf8(&bytes).ok()?)?;
    object(claims.get("payment_amount")?.get())?.get("amount")?.get().parse().ok()
}

/// The id of a valid mandate for exactly this checkout, or why it is refused. The
/// id is the digest of the signed part: one signature can be written several ways.
pub(crate) fn verify(key: &Key, token: &str, checkout: &str, units: u128, now: i64) -> Result<String, &'static str> {
    if token.is_empty() || token.len() > MAX_TOKEN {
        return Err("the mandate is missing or too large");
    }
    let mut parts = token.split('.');
    let (Some(head), Some(body), Some(sign), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("the mandate must have three parts");
    };
    let read = |part: &str| -> Result<Value, &'static str> {
        let bytes = URL_SAFE_NO_PAD.decode(part).map_err(|_| "the mandate is not base64url")?;
        serde_json::from_slice(&bytes).map_err(|_| "the mandate is not JSON")
    };
    if read(head)?.get("alg").and_then(Value::as_str) != Some("ES256") {
        return Err("the mandate must be signed with ES256");
    }
    let signature = URL_SAFE_NO_PAD.decode(sign).map_err(|_| "the mandate signature is not base64url")?;
    let signed = &token[..head.len() + 1 + body.len()];
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &key.0)
        .verify(signed.as_bytes(), &signature)
        .map_err(|_| "the mandate signature is not valid")?;
    let claims = read(body)?;
    if claims.get("vct").and_then(Value::as_str) != Some(VCT) {
        return Err("the mandate is not a closed payment mandate");
    }
    if claims.get("exp").and_then(Value::as_i64).is_none_or(|exp| exp <= now) {
        return Err("the mandate has ended");
    }
    if claims.get("transaction_id").and_then(Value::as_str) != Some(checkout) {
        return Err("the mandate is for another checkout");
    }
    if amount(body) != Some(units) {
        return Err("the mandate is for another amount");
    }
    Ok(hex_digest(&[signed.as_bytes()]))
}
