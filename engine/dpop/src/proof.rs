//! The check of one DPoP proof (RFC 9449, section 4.3). It reads no clock, keeps
//! nothing and logs nothing. Single use is checked by the caller, after this.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{Context, SHA256};
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use serde::{Deserialize, Deserializer, de::IgnoredAny};

use crate::nonce::{NONCE_LIFE, NonceKey};
use crate::uri::normal_url;
use crate::{ALG, thumbprint, token_hash};

/// The longest proof, in bytes.
pub const MAX_PROOF: usize = 4096;
/// Seconds that `iat` may be before or after the clock of the server.
pub const WINDOW: i64 = 60;
const MAX_JTI: usize = 256;

/// Where clients of this server send their requests.
#[derive(Clone, Copy)]
pub enum Address<'a> {
    /// The public addresses, each in normal form ([`crate::normal_origin`]).
    Public(&'a [String]),
    /// Dev only: an address of this computer, with any port.
    ThisComputer,
}

/// What the request is, as the server sees it.
pub struct Expect<'a> {
    /// The method of the request.
    pub method: &'a str,
    pub address: Address<'a>,
    /// The path of the request as received, without the query.
    pub path: &'a str,
    /// The access token of the request. `None` for a request that asks for tokens.
    pub token: Option<&'a [u8]>,
    /// The `jkt` that the token or the session is bound to.
    pub bound: Option<&'a str>,
    /// Seconds since 1970.
    pub now: i64,
    /// Set: the proof must hold a nonce of this key.
    pub nonce: Option<&'a NonceKey>,
}

/// A proof that passed every check but single use.
#[derive(Debug)]
pub struct Accepted {
    /// The thumbprint of the key that signed.
    pub jkt: String,
    /// The name of this proof for the replay store: a hash of the key and `jti`.
    pub once: [u8; 32],
    /// Seconds since 1970 from which this proof is refused by its age.
    pub until: i64,
}

/// Why a proof is refused. No value of the request is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Form,
    Type,
    Algorithm,
    Key,
    Claims,
    Signature,
    Method,
    Address,
    Time,
    TokenHash,
    /// The key of the proof is not the one that the token is bound to.
    Binding,
    /// The server asks for a (new) nonce.
    Nonce,
}

impl Fault {
    /// The `error` of the answer (RFC 9449, sections 5, 7.1 and 8).
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Binding => "invalid_token",
            Self::Nonce => "use_dpop_nonce",
            _ => "invalid_dpop_proof",
        }
    }

    /// Words for the developer of the client, safe for a header.
    #[must_use]
    pub fn words(self) -> &'static str {
        match self {
            Self::Form => "the DPoP proof is not one signed JWT",
            Self::Type => "typ of the proof must be dpop+jwt",
            Self::Algorithm => "the proof must be signed with ES256",
            Self::Key => "jwk must be a public P-256 key",
            Self::Claims => "the proof needs jti, htm, htu and iat",
            Self::Signature => "the signature of the proof is wrong",
            Self::Method => "htm is not the method of this request",
            Self::Address => "htu is not the address of this request",
            Self::Time => "iat of the proof is too far from the clock of the server",
            Self::TokenHash => "ath is not the hash of this access token",
            Self::Binding => "the token is bound to another key",
            Self::Nonce => "the proof needs the nonce of the header DPoP-Nonce",
        }
    }
}

#[derive(Deserialize)]
struct Header {
    typ: String,
    alg: String,
    jwk: Jwk,
    #[serde(default, deserialize_with = "present")]
    crit: bool,
    #[serde(default, deserialize_with = "present")]
    b64: bool,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    crv: String,
    x: String,
    y: String,
    /// The private part of an EC key: never accepted, also not as `null`.
    #[serde(default, deserialize_with = "present")]
    d: bool,
}

fn present<'de, D: Deserializer<'de>>(value: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(value)?;
    Ok(true)
}

/// A name that comes twice makes the reading fail; names of extensions are passed over.
#[derive(Deserialize)]
struct Body {
    jti: String,
    htm: String,
    htu: String,
    iat: f64,
    ath: Option<String>,
    nonce: Option<String>,
}

fn decode(part: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(part).ok()
}

fn coordinate(text: &str) -> Option<[u8; 32]> {
    decode(text)?.try_into().ok()
}

/// Checks one proof. `proof` is the value of the only `DPoP` header.
///
/// # Errors
/// The first check that does not hold.
pub fn check(proof: &[u8], expect: &Expect<'_>) -> Result<Accepted, Fault> {
    let text = std::str::from_utf8(proof).ok().filter(|text| text.len() <= MAX_PROOF).ok_or(Fault::Form)?;
    let (signed, signature) = text.rsplit_once('.').ok_or(Fault::Form)?;
    let (header, body) = signed.split_once('.').ok_or(Fault::Form)?;
    let signature = decode(signature).ok_or(Fault::Form)?;
    let header = decode(header).ok_or(Fault::Form)?;
    let header: Header = serde_json::from_slice(&header).map_err(|_| Fault::Form)?;
    if header.typ != "dpop+jwt" {
        return Err(Fault::Type);
    }
    if header.alg != ALG || header.crit || header.b64 {
        return Err(Fault::Algorithm);
    }
    let jwk = &header.jwk;
    if jwk.kty != "EC" || jwk.crv != "P-256" || jwk.d {
        return Err(Fault::Key);
    }
    let (x, y) = coordinate(&jwk.x).zip(coordinate(&jwk.y)).ok_or(Fault::Key)?;
    let body = decode(body).ok_or(Fault::Form)?;
    let body: Body = serde_json::from_slice(&body).map_err(|_| Fault::Claims)?;
    if body.jti.is_empty() || body.jti.len() > MAX_JTI {
        return Err(Fault::Claims);
    }
    if body.htm != expect.method {
        return Err(Fault::Method);
    }
    address(&body.htu, expect)?;
    let until = age(&body, expect)?;
    if let Some(token) = expect.token
        && body.ath.as_deref() != Some(token_hash(token).as_str())
    {
        return Err(Fault::TokenHash);
    }
    let jkt = thumbprint(&x, &y);
    if expect.bound.is_some_and(|bound| bound != jkt) {
        return Err(Fault::Binding);
    }
    // Last, as the costly step. ring also checks that the point is on the curve.
    let point = [&[4][..], &x, &y].concat();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &point)
        .verify(signed.as_bytes(), &signature)
        .map_err(|_| Fault::Signature)?;
    let mut once = Context::new(&SHA256);
    once.update(jkt.as_bytes());
    once.update(body.jti.as_bytes());
    let once = once.finish().as_ref().try_into().map_err(|_| Fault::Form)?;
    Ok(Accepted { jkt, once, until })
}

/// `htu` without query and fragment is one of the public addresses and the path.
fn address(htu: &str, expect: &Expect<'_>) -> Result<(), Fault> {
    let sent = normal_url(htu).ok_or(Fault::Address)?;
    let at = |origin: &str| normal_url(&format!("{origin}{}", expect.path)).is_some_and(|here| here == sent);
    let fits = match expect.address {
        Address::Public(origins) => origins.iter().any(|origin| at(origin)),
        Address::ThisComputer => this_computer(&sent).is_some_and(at),
    };
    fits.then_some(()).ok_or(Fault::Address)
}

/// The origin of an address in normal form, when its host is this computer.
fn this_computer(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    let origin = &url[..start + url[start..].find('/')?];
    let authority = &origin[start..];
    let host = match authority.rfind(':') {
        Some(at) if !authority[at..].contains(']') => &authority[..at],
        _ => authority,
    };
    matches!(host, "localhost" | "127.0.0.1" | "[::1]").then_some(origin)
}

/// With a nonce its time counts and `iat` does not, so the clock of the client
/// does not matter. Gives the second from which the proof is refused.
fn age(body: &Body, expect: &Expect<'_>) -> Result<i64, Fault> {
    if let Some(key) = expect.nonce {
        let nonce = body.nonce.as_deref().ok_or(Fault::Nonce)?;
        let made = key.read(nonce, expect.now).ok_or(Fault::Nonce)?;
        return Ok(made.saturating_add(NONCE_LIFE + 1));
    }
    let iat = body.iat;
    let early = (expect.now - WINDOW) as f64;
    let late = (expect.now + WINDOW) as f64;
    if !(early..=late).contains(&iat) {
        return Err(Fault::Time);
    }
    Ok((iat.ceil() as i64).saturating_add(WINDOW + 1))
}
