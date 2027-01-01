//! What other servers read to check our access tokens without asking us: the
//! public keys (RFC 7517) and the server metadata (RFC 8414). Only public halves
//! ever come here.

use serde::Serialize;

use crate::crypto;
use crate::fault::Fault;
use crate::settings::Dpop;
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
    /// Required by RFC 8414. Without the module `oauth`, which brings its own value,
    /// there is no authorization endpoint, so the one honest value is `none`.
    response_types_supported: [&'static str; 1],
    /// RFC 9449, section 5.1: only when proofs are taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    dpop_signing_alg_values_supported: Option<[&'static str; 1]>,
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
        // The second name is where OpenID Connect looks. Both say the same.
        "oauth-authorization-server" | "openid-configuration" => {
            let issuer = state.config.issuer.as_deref().ok_or(Fault::NotFound)?;
            let jwks_uri = format!("{issuer}/.well-known/jwks.json");
            let dpop_signing_alg_values_supported = (state.config.dpop != Dpop::Off).then_some(["ES256"]);
            let more = state.outside.metadata();
            if more.is_none() && name == "openid-configuration" {
                return Err(Fault::NotFound);
            }
            let response_types_supported = ["none"];
            let metadata = Metadata { issuer, jwks_uri, response_types_supported, dpop_signing_alg_values_supported };
            let Some(more) = more else { return Web::public(&metadata, MAX_AGE) };
            let whole = serde_json::to_value(&metadata).map_err(|_| Fault::internal("the metadata could not be written"))?;
            let mut whole = whole.as_object().cloned().unwrap_or_default();
            whole.extend(more.iter().map(|(name, value)| match value.as_str() {
                // The module that answers there knows only the path.
                Some(path) if name.ends_with("_endpoint") => (name.clone(), format!("{}{path}", issuer.trim_end_matches('/')).into()),
                _ => (name.clone(), value.clone()),
            }));
            Web::public(&whole, MAX_AGE)
        }
        _ => Err(Fault::NotFound),
    }
}
