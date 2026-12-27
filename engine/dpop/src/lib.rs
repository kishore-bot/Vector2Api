//! DPoP (RFC 9449): a token is bound to a key of the client, and every request
//! proves that the client holds it. A stolen token is then of no use.
//!
//! [`check`] is the whole check of one proof except its single use, which needs
//! memory: [`ReplayStore`]. No proof, token or key is ever put into an error.

mod make;
mod nonce;
mod proof;
mod replay;
#[cfg(test)]
mod tests;
mod uri;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};

pub use make::{ClientKey, Claims};
pub use nonce::{NONCE_LIFE, NonceKey};
pub use proof::{Accepted, Address, Expect, Fault, MAX_PROOF, WINDOW, check};
pub use replay::{BUCKET, Class, LocalReplay, REPLAY_SHARDS, Replay, ReplayStore, SHARD_BYTES, SLOT, Seen, bucket_of, take};
pub use uri::{normal_origin, normal_url};

/// The one algorithm of a proof.
pub const ALG: &str = "ES256";

/// base64url without padding.
#[must_use]
pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The `ath` of a proof: the hash of the access token.
#[must_use]
pub fn token_hash(token: &[u8]) -> String {
    b64(digest(&SHA256, token).as_ref())
}

/// The JWK thumbprint (RFC 7638) of a P-256 key from its two coordinates, as the
/// `jkt` of a token holds it. The members stand in the order of their names.
#[must_use]
pub fn thumbprint(x: &[u8; 32], y: &[u8; 32]) -> String {
    let jwk = format!(r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#, b64(x), b64(y));
    b64(digest(&SHA256, jwk.as_bytes()).as_ref())
}

/// Whether a text has the form of a thumbprint: 32 bytes in base64url.
#[must_use]
pub fn is_thumbprint(text: &str) -> bool {
    text.len() == 43 && URL_SAFE_NO_PAD.decode(text).is_ok()
}
