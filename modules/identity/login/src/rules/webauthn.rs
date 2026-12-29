//! The checks of WebAuthn (passkeys) with `none` attestation. Every refusal is
//! the same `None`.

use serde::Deserialize;

use crate::crypto;
use crate::rules::{cbor, cose};

const PRESENT: u8 = 0x01;
const VERIFIED: u8 = 0x04;
const WITH_KEY: u8 = 0x40;
const MOST: usize = 8192;

/// The website that passkeys belong to.
pub(crate) struct Site<'a> {
    pub(crate) rp_id: &'a str,
    pub(crate) origins: &'a [String],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Credential {
    pub(crate) id: Vec<u8>,
    pub(crate) algorithm: i64,
    pub(crate) public_key: Vec<u8>,
    pub(crate) counter: u32,
}

#[derive(Deserialize)]
struct ClientData {
    #[serde(rename = "type")]
    kind: String,
    challenge: String,
    origin: String,
    #[serde(default, rename = "crossOrigin")]
    cross_origin: Option<bool>,
}

/// A base64url value of the browser, with a limit.
pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    if text.len() > MOST * 2 {
        return None;
    }
    crypto::unb64(text.trim_end_matches('='))
}

/// The challenge that the browser says it signed. Not checked yet.
pub(crate) fn challenge_of(client_data: &[u8]) -> Option<String> {
    if client_data.len() > MOST {
        return None;
    }
    serde_json::from_slice::<ClientData>(client_data).ok().map(|data| data.challenge)
}

fn client(client_data: &[u8], kind: &str, challenge: &str, site: &Site<'_>) -> Option<()> {
    let data: ClientData = serde_json::from_slice(client_data).ok()?;
    let good = data.kind == kind
        && site.origins.contains(&data.origin)
        && data.cross_origin != Some(true)
        && crypto::same(data.challenge.as_bytes(), challenge.as_bytes());
    good.then_some(())
}

/// The flags and the sign counter, after the site and the user were checked.
pub(crate) fn authenticator(data: &[u8], rp_id: &str) -> Option<(u8, u32)> {
    let (head, _) = data.split_first_chunk::<37>()?;
    if head[..32] != crypto::sha256(rp_id.as_bytes()) {
        return None;
    }
    let flags = head[32];
    // A passkey is the whole login, so the device must have checked who holds it.
    if flags & (PRESENT | VERIFIED) != PRESENT | VERIFIED {
        return None;
    }
    Some((flags, u32::from_be_bytes([head[33], head[34], head[35], head[36]])))
}

/// The credential id and public key in the authenticator data of a registration.
pub(crate) fn attested(data: &[u8]) -> Option<(Vec<u8>, i64, Vec<u8>)> {
    // 32 hash, 1 flags, 4 counter, 16 AAGUID, 2 length.
    let size = usize::from(u16::from_be_bytes([*data.get(53)?, *data.get(54)?]));
    if !(1..=1023).contains(&size) {
        return None;
    }
    let id = data.get(55..55 + size)?;
    let (key, _) = cbor::decode(&data[55 + size..])?;
    let (algorithm, public_key) = cose::public_key(&key)?;
    Some((id.to_vec(), algorithm, public_key))
}

/// The `authData` of an attestation object of the kind `none`.
pub(crate) fn auth_data(attestation: &[u8]) -> Option<&[u8]> {
    let (found, rest) = cbor::decode(attestation)?;
    let none = matches!(found.name("fmt"), Some(cbor::Item::Text("none")))
        && matches!(found.name("attStmt"), Some(cbor::Item::Map(pairs)) if pairs.is_empty());
    match found.name("authData") {
        Some(&cbor::Item::Bytes(data)) if none && rest.is_empty() => Some(data),
        _ => None,
    }
}

pub(crate) fn registration(
    client_data: &[u8],
    attestation: &[u8],
    challenge: &str,
    site: &Site<'_>,
) -> Option<Credential> {
    client(client_data, "webauthn.create", challenge, site)?;
    let data = auth_data(attestation)?;
    let (flags, counter) = authenticator(data, site.rp_id)?;
    if flags & WITH_KEY == 0 {
        return None;
    }
    let (id, algorithm, public_key) = attested(data)?;
    Some(Credential { id, algorithm, public_key, counter })
}

/// The new sign counter of a good login with this credential.
pub(crate) fn assertion(
    client_data: &[u8],
    data: &[u8],
    signature: &[u8],
    challenge: &str,
    site: &Site<'_>,
    credential: &Credential,
) -> Option<u32> {
    client(client_data, "webauthn.get", challenge, site)?;
    let (_, counter) = authenticator(data, site.rp_id)?;
    let mut signed = data.to_vec();
    signed.extend_from_slice(&crypto::sha256(client_data));
    if !cose::verify(credential.algorithm, &credential.public_key, &signed, signature) {
        return None;
    }
    // A counter that does not go up means a copied key. Many passkeys always send 0.
    if (counter != 0 || credential.counter != 0) && counter <= credential.counter {
        return None;
    }
    Some(counter)
}
