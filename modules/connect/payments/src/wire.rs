//! The words of x402 version 2 (specs/x402-specification-v2.md and
//! specs/transports-v2/http.md, read on 27 December 2026).

use aws_lc_rs::digest::{SHA256, digest};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::settings::PaySettings;

pub(crate) const VERSION: i64 = 2;
pub(crate) const REQUIRED: &str = "payment-required";
pub(crate) const SIGNATURE: &str = "payment-signature";
pub(crate) const RESPONSE: &str = "payment-response";
pub(crate) const MANDATE: &str = "ap2-mandate";
/// The secret of a client that wants to ask for its answer again.
pub(crate) const REPEAT: &str = "idempotency-key";
/// The longest payment header that is read.
pub(crate) const MAX_HEADER: usize = 16 * 1024;

pub(crate) fn hex_digest(parts: &[&[u8]]) -> String {
    let mut joined = Vec::new();
    for part in parts {
        // The length keeps ["ab", "c"] apart from ["a", "bc"].
        joined.extend_from_slice(&(part.len() as u64).to_be_bytes());
        joined.extend_from_slice(part);
    }
    digest(&SHA256, &joined).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `PaymentRequirements`: what one call costs, from the settings alone.
pub(crate) fn terms(settings: &PaySettings, units: u128) -> Value {
    json!({
        "scheme": "exact",
        "network": settings.network,
        "amount": units.to_string(),
        "asset": settings.asset,
        "payTo": settings.pay_to,
        "maxTimeoutSeconds": settings.max_seconds,
        "extra": {"name": settings.token_name, "version": settings.token_version},
    })
}

/// The `PaymentRequired` object, as the body and as the header of a 402.
pub(crate) fn required(terms: &Value, url: &str, why: &str, ap2: Option<String>) -> Value {
    let mut all = json!({"x402Version": VERSION, "error": why, "resource": {"url": url}, "accepts": [terms]});
    if let Some(id) = ap2 {
        all["extensions"] = json!({"ap2": {"transaction_id": id}});
    }
    all
}

pub(crate) fn encode(value: &Value) -> String {
    STANDARD.encode(value.to_string())
}

/// The JSON object in a payment header.
pub(crate) fn decode(header: &str) -> Option<Value> {
    if header.is_empty() || header.len() > MAX_HEADER {
        return None;
    }
    let bytes = STANDARD.decode(header).ok()?;
    serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object)
}

/// A price such as `"0.01"` in atomic units of a token with `decimals`.
pub(crate) fn units(price: &str, decimals: u32) -> Option<u128> {
    let (whole, part) = price.split_once('.').unwrap_or((price, ""));
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || whole.len() > 18 || !digits(whole) || !digits(part) || part.len() > decimals as usize {
        return None;
    }
    let scale = 10u128.checked_pow(decimals)?;
    let low = if part.is_empty() { 0 } else { part.parse::<u128>().ok()? * 10u128.pow(decimals - part.len() as u32) };
    let all = whole.parse::<u128>().ok()?.checked_mul(scale)?.checked_add(low)?;
    (all > 0).then_some(all)
}
