//! `[login]` of vector.toml and the keys from the vault. Every refusal says what to change.

mod parse;
mod rules;

use std::fmt;

use crate::secret::Secret;

/// The keys, from the vault (`vector2 secrets set login.key`).
#[derive(Clone, Default)]
pub(crate) struct Keys {
    pub(crate) key: Option<Secret>,
    pub(crate) previous: Option<Secret>,
    pub(crate) data: Option<Secret>,
    pub(crate) previous_data: Option<Secret>,
}

/// `[login] dpop`: tokens bound to a key of the client (RFC 9449).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dpop {
    /// No proof is read; a bound token is refused.
    Off,
    /// A client that sends a proof gets bound tokens.
    Optional,
    /// Tokens in an answer body are always bound.
    Required,
}

/// The checked settings.
#[derive(Clone)]
pub struct Config {
    pub(crate) sign_up: bool,
    /// The tenant of every new user who signs up.
    pub(crate) tenant: Option<String>,
    /// The permissions of every new user who signs up.
    pub(crate) permissions: Vec<String>,
    pub(crate) cookie: bool,
    pub(crate) origins: Vec<String>,
    /// Seconds.
    pub(crate) access: i64,
    pub(crate) refresh: i64,
    /// As written; [`Config::idle`] is what counts.
    pub(crate) idle: Option<i64>,
    pub(crate) api_keys: bool,
    pub(crate) dpop: Dpop,
    pub(crate) totp: bool,
    /// The host that passkeys belong to; empty: passkeys are off.
    pub(crate) passkeys: String,
    pub(crate) confirm_mail: bool,
    /// A mail to the owner when the login of an account changes.
    pub(crate) change_mails: bool,
    pub(crate) reset_url: Option<String>,
    pub(crate) confirm_url: Option<String>,
    /// The `aud` of the tokens and the issuer of the authenticator app.
    pub(crate) name: String,
    /// Serve the public keys and the server metadata under `/.well-known/`.
    pub(crate) publish: bool,
    /// The public address of this server, and the `iss` of the tokens.
    pub(crate) issuer: Option<String>,
    /// The database entry, "" for `[db]`.
    pub(crate) database: String,
    pub(crate) argon_memory_kib: u32,
    pub(crate) argon_rounds: u32,
    pub(crate) hashes_at_once: usize,
    pub(crate) flavor: String,
    pub(crate) keys: Keys,
}

/// A session that is not refreshed for this long ends, when `idle` is not set.
const IDLE: i64 = 7 * 86400;

impl Config {
    /// Seconds without a refresh after which a session ends.
    pub(crate) fn idle(&self) -> i64 {
        self.idle.unwrap_or_else(|| IDLE.min(self.refresh))
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config").field("flavor", &self.flavor).finish_non_exhaustive()
    }
}
