//! Signed tokens of an outside provider (JWS compact, RFC 7515): signature, keys
//! (JWKS, RFC 7517) and claims. A part: linked in, with no module type of its own.
//!
//! The rules that hold everywhere:
//! - The algorithm comes from the key and the settings. The `alg` of the token only
//!   names one of those. `none` and HMAC do not exist here.
//! - Keys come from the configured provider, never from the token.
//! - No token, key or claim value is put into an error, a log line or `Debug`.
//!
//! There is no cache of verified tokens here: the engine keeps the answer.

mod alg;
mod claims;
mod error;
mod fetch;
mod gate;
mod json;
mod jws;
mod keys;
mod sign;
#[cfg(test)]
mod tests;

pub use alg::{Alg, Algs};
pub use claims::{ClaimName, Identity, MAX_PERMISSIONS, Policy, TenantRule, valid_identifier, valid_permission};
pub use error::{Refusal, Setup};
pub use fetch::{Metadata, Refresher, Source, checked_url};
pub use gate::{Gate, Verified, Verifier};
pub use json::object as strict_object;
pub use jws::{MAX_TOKEN, Token};
pub use keys::{KeySet, KeyStore, Loaded, MIN_FORCED_GAP};
pub use sign::Signer;

/// Seconds since 1970. A clock before 1970 gives the far future, so that every
/// token counts as expired.
#[must_use]
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(u64::MAX / 2, |time| time.as_secs())
}
