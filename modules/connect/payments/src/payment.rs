//! Checks one payment against the own terms and the clock. The facilitator then
//! checks the signature and the balance; nothing here trusts the client's copy of
//! the terms.

use serde_json::Value;

use crate::settings::{PaySettings, address};
use crate::wire::{VERSION, hex_digest};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Payment {
    /// What makes this payment one of a kind: network, token, payer and nonce.
    pub(crate) id: String,
    pub(crate) payer: String,
    /// Part of the binding: payer and nonce are public on the chain.
    pub(crate) signature: String,
}

/// Why it is refused: the status and a text that is safe for the client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal(pub(crate) i64, pub(crate) &'static str);

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Refusal> {
    value.get(key).and_then(Value::as_str).ok_or(Refusal(400, "the payment lacks a field"))
}

/// A Unix time, sent as a text or a number.
fn time(value: &Value, key: &str) -> Result<i64, Refusal> {
    let found = value.get(key);
    let found = found.and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|text| text.parse().ok())));
    found.ok_or(Refusal(400, "the payment lacks a time"))
}

pub(crate) fn hex(text: &str, bytes: std::ops::RangeInclusive<usize>) -> bool {
    text.strip_prefix("0x").is_some_and(|h| {
        h.len() % 2 == 0 && bytes.contains(&(h.len() / 2)) && h.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn authorization(payload: &Value) -> Result<(&str, &Value), Refusal> {
    let inner = payload.get("payload").ok_or(Refusal(400, "the payment has no payload"))?;
    if inner.get("transaction").is_some() || inner.get("permit2Authorization").is_some() {
        return Err(Refusal(400, "only an EIP-3009 authorization is served"));
    }
    let signature = field(inner, "signature")?;
    if !hex(signature, 64..=4096) {
        return Err(Refusal(400, "the signature is not hex"));
    }
    let auth = inner.get("authorization").ok_or(Refusal(400, "the payment has no authorization"))?;
    Ok((signature, auth))
}

/// The form of the payment and what names it. It reads no setting and no clock,
/// so that a repeat is found however late it comes and whatever the settings are.
pub(crate) fn identify(payload: &Value) -> Result<Payment, Refusal> {
    if payload.get("x402Version").and_then(Value::as_i64) != Some(VERSION) {
        return Err(Refusal(400, "only x402 version 2 is served"));
    }
    let accepted = payload.get("accepted").ok_or(Refusal(400, "the payment names no accepted terms"))?;
    let (network, asset) = (field(accepted, "network")?, field(accepted, "asset")?);
    let (signature, auth) = authorization(payload)?;
    let (from, nonce) = (field(auth, "from")?, field(auth, "nonce")?);
    if !address(from) || !hex(nonce, 32..=32) {
        return Err(Refusal(400, "from or nonce has a wrong form"));
    }
    let lower = |text: &str| text.to_ascii_lowercase();
    let id = hex_digest(&[network.as_bytes(), lower(asset).as_bytes(), lower(from).as_bytes(), lower(nonce).as_bytes()]);
    Ok(Payment { id, payer: lower(from), signature: lower(signature) })
}

/// For a payment that is not stored yet: `terms` are our own requirements.
pub(crate) fn check(settings: &PaySettings, terms: &Value, payload: &Value, now: i64) -> Result<(), Refusal> {
    let accepted = payload.get("accepted").ok_or(Refusal(400, "the payment names no accepted terms"))?;
    for key in ["scheme", "network", "amount"] {
        if accepted.get(key) != terms.get(key) {
            return Err(Refusal(402, "the payment is for other terms"));
        }
    }
    for key in ["asset", "payTo"] {
        if !field(accepted, key)?.eq_ignore_ascii_case(terms[key].as_str().unwrap_or_default()) {
            return Err(Refusal(402, "the payment is for other terms"));
        }
    }
    let (_, auth) = authorization(payload)?;
    if !field(auth, "to")?.eq_ignore_ascii_case(&settings.pay_to) {
        return Err(Refusal(402, "the authorization pays another receiver"));
    }
    if terms["amount"].as_str() != Some(field(auth, "value")?) {
        return Err(Refusal(402, "the authorization is for another amount"));
    }
    if time(auth, "validAfter")? > now {
        return Err(Refusal(402, "the authorization is not valid yet"));
    }
    if time(auth, "validBefore")? < now.saturating_add(settings.margin()) {
        return Err(Refusal(402, "the authorization has ended or ends too soon"));
    }
    Ok(())
}
