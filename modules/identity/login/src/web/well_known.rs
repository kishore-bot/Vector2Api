//! What other servers read to check our access tokens without asking us: the
//! public keys (RFC 7517) and the server metadata (RFC 8414). Only public halves
//! ever come here.

use serde::Serialize;

use crate::crypto;
use crate::fault::Fault;
use crate::state::State;
use crate::web::reply::Web;
use crate::web::request::Request;

/// Seconds that another server may keep an answer. A new signing key is
/// published longer than this before it signs.
pub(crate) const MAX_AGE: u32 = 300;

/// One public P-256 key. There is no field for a private part.
#[derive(Serialize)]
struct Jwk<'a> {
    kty: &'static str,
    crv: &'static str,
    #[serde(rename = "use")]
    usage: &'static str,
    alg: &'static str,
    kid: &'a str,
    x: String,
    y: String,
}

#[derive(Serialize)]
struct KeySet<'a> {
    keys: Vec<Jwk<'a>>,
}

#[derive(Serialize)]
struct Metadata<'a> {
    issuer: &'a str,
    jwks_uri: String,
    /// Required by RFC 8414. There is no authorization endpoint here, so the one
    /// honest value is `none`.
    response_types_supported: [&'static str; 1],
}

/// `(kid, x || y)` of a key to its JWK. `None`: not an uncompressed point.
fn jwk<'a>(kid: &'a str, point: &[u8]) -> Option<Jwk<'a>> {
    let [4, rest @ ..] = point else { return None };
    let (x, y) = rest.split_at_checked(32)?;
    (y.len() == 32).then(|| Jwk {
        kty: "EC",
        crv: "P-256",
        usage: "sig",
        alg: "ES256",
        kid,
        x: crypto::b64(x),
        y: crypto::b64(y),
    })
}

pub(crate) fn answer(state: &State, request: &Request<'_>, name: &str) -> Result<Web, Fault> {
    if !state.config.publish || !matches!(request.method, "GET" | "HEAD") {
        return Err(Fault::NotFound);
    }
    match name {
        "jwks.json" => {
            let ring = state.signer.ring();
            let keys = ring.published(state.now()).filter_map(|key| jwk(&key.kid, &key.point)).collect();
            Web::public(&KeySet { keys }, MAX_AGE)
        }
        "oauth-authorization-server" => {
            let issuer = state.config.issuer.as_deref().ok_or(Fault::NotFound)?;
            let jwks_uri = format!("{issuer}/.well-known/jwks.json");
            Web::public(&Metadata { issuer, jwks_uri, response_types_supported: ["none"] }, MAX_AGE)
        }
        _ => Err(Fault::NotFound),
    }
}
