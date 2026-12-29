//! Login for a website: authorization code with PKCE (OpenID Connect Core 3.1,
//! RFC 7636, RFC 9700, RFC 9207).
//!
//! What the browser holds is sealed (encrypted and signed) with `cookie_key`, so
//! every worker can read it and no table is needed: `__Host-oidc` for the login in
//! progress, `__Host-access` for the session. The provider's tokens are read once
//! and dropped.

mod callback;
mod exchange;
mod form;
mod rate;
mod request;
mod seal;
mod session;
mod start;
mod used;
mod web;

use v2_client::Client;
use v2_identity::{Signer, Verifier};
use v2_sdk::Error;
use zeroize::Zeroizing;

pub(crate) use callback::callback;
pub(crate) use session::Session;
pub(crate) use start::{logout, start};
#[cfg(test)]
pub(crate) use start::{challenge, origin_of};

pub(crate) use form::decode_query;
#[cfg(test)]
pub(crate) use form::encode;
#[cfg(test)]
pub(crate) use request::Request;
#[cfg(test)]
pub(crate) use seal::Sealer as TestSealer;
#[cfg(test)]
pub(crate) use session::Pending;
#[cfg(test)]
pub(crate) use rate::Rate;
#[cfg(test)]
pub(crate) use used::Used;

use seal::Sealer;

/// The first bytes of a session token of this module. A JWS never starts so: its
/// header is base64url of `{`, which starts with `ey`.
pub(crate) const SESSION_PREFIX: &[u8] = b"v2o1.";

/// How the client proves who it is.
pub(crate) enum Secret {
    Basic(Zeroizing<String>),
    Key(Signer),
}

/// The login of one provider.
pub(crate) struct Login {
    pub(crate) name: String,
    pub(crate) client_id: String,
    pub(crate) redirect_uri: String,
    pub(crate) scopes: String,
    pub(crate) secret: Secret,
    pub(crate) client: Client,
    /// Checks ID tokens.
    pub(crate) verifier: Verifier,
}

pub(crate) struct LoginState {
    providers: Vec<Login>,
    /// Seals the login in progress.
    pending: Sealer,
    /// Seals sessions. Another key, so that one is never taken for the other.
    sessions: Sealer,
    used: used::Used,
    rate: rate::Rate,
    after_login: String,
    session_seconds: u64,
}

impl LoginState {
    pub(crate) fn new(
        providers: Vec<Login>,
        cookie_key: &[u8],
        after_login: String,
        session_seconds: u64,
    ) -> Result<Self, Error> {
        Ok(Self {
            providers,
            pending: Sealer::new(cookie_key, "v2 oidc login 1")?,
            sessions: Sealer::new(cookie_key, "v2 oidc session 1")?,
            used: used::Used::default(),
            rate: rate::Rate::default(),
            after_login,
            session_seconds,
        })
    }

    /// The provider of this name; without a name, the only one.
    fn provider(&self, name: Option<&str>) -> Option<&Login> {
        match name {
            Some(name) => self.providers.iter().find(|one| one.name == name),
            None => match self.providers.as_slice() {
                [only] => Some(only),
                _ => None,
            },
        }
    }
}
