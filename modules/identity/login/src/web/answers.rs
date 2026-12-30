//! The answers of the routes, in the names of 1.0.0.

use serde::Serialize;

use crate::fault::Fault;
use crate::flows::reset::Done;
use crate::flows::session::Tokens;
use crate::state::State;
use crate::store::{Account, ApiKey, Passkey};
use crate::web::cookies;
use crate::web::reply::Web;
use crate::web::request::Request;

#[derive(Serialize)]
struct TokenAnswer<'a> {
    expires_in: i64,
    /// `DPoP` for bound tokens (RFC 9449, section 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    token_type: Option<&'static str>,
    /// Left out when the tokens are in cookies, where no script reads them.
    #[serde(skip_serializing_if = "Option::is_none")]
    access_token: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<&'a str>,
    /// Only after a password change: the API keys that stay.
    #[serde(skip_serializing_if = "Option::is_none")]
    api_keys: Option<usize>,
}

/// The tokens in the body, for a client that keeps them itself.
pub(crate) fn tokens_in_body(tokens: &Tokens) -> Result<Web, Fault> {
    let shown = TokenAnswer {
        expires_in: tokens.expires_in,
        token_type: tokens.bound.then_some("DPoP"),
        access_token: Some(tokens.access.expose()),
        refresh_token: Some(tokens.refresh.expose()),
        api_keys: tokens.api_keys,
    };
    Web::json(200, &shown)
}

/// The answer of a login: in cookies when they are on and a browser asks (it sends
/// an `Origin` on every POST, which was checked), else in the body, for an app that
/// keeps the tokens itself.
pub(crate) fn tokens(state: &State, request: &Request<'_>, tokens: &Tokens) -> Result<Web, Fault> {
    // A browser that sends a proof keeps its tokens itself: a cookie could not be
    // sent with a proof.
    if !state.config.cookie || request.origin.is_none() || tokens.bound {
        return tokens_in_body(tokens);
    }
    let shown = TokenAnswer {
        expires_in: tokens.expires_in,
        token_type: None,
        access_token: None,
        refresh_token: None,
        api_keys: tokens.api_keys,
    };
    let mut web = Web::json(200, &shown)?;
    web.headers.extend(cookies::set(
        tokens.access.expose(),
        tokens.expires_in,
        tokens.refresh.expose(),
        tokens.refresh_expires_in,
    ));
    Ok(web)
}

/// 204, and the cookies go.
pub(crate) fn logged_out(state: &State) -> Web {
    let mut web = Web::empty(204);
    if state.config.cookie {
        web.headers.extend(cookies::clear());
    }
    web
}

#[derive(Serialize)]
pub(crate) struct Me<'a> {
    pub(crate) id: &'a str,
    pub(crate) tenant: &'a str,
    pub(crate) username: &'a str,
    pub(crate) permissions: &'a [String],
}

impl<'a> Me<'a> {
    pub(crate) fn of(account: &'a Account, permissions: &'a [String]) -> Self {
        Self { id: &account.id, tenant: &account.tenant, username: &account.username, permissions }
    }
}

#[derive(Serialize)]
pub(crate) struct KeyInfo<'a> {
    id: &'a str,
    name: &'a str,
    permissions: &'a [String],
    expires: i64,
}

impl<'a> KeyInfo<'a> {
    pub(crate) fn of(key: &'a ApiKey) -> Self {
        Self { id: &key.id, name: &key.name, permissions: &key.cap, expires: key.expires }
    }
}

#[derive(Serialize)]
pub(crate) struct CreatedKey<'a> {
    /// Shown only now.
    pub(crate) key: &'a str,
    pub(crate) info: KeyInfo<'a>,
}

#[derive(Serialize)]
pub(crate) struct PasskeyInfo<'a> {
    id: &'a str,
    name: &'a str,
    /// Seconds since 1970.
    added: i64,
    /// Seconds since 1970. 0: never used to log in.
    last_used: i64,
}

impl<'a> PasskeyInfo<'a> {
    pub(crate) fn of(passkey: &'a Passkey) -> Self {
        Self { id: &passkey.id, name: &passkey.name, added: passkey.added, last_used: passkey.last_used }
    }
}

#[derive(Serialize)]
struct ResetAnswer<'a> {
    api_keys_ended: i64,
    /// They stay: the person checks them.
    passkeys: Vec<PasskeyInfo<'a>>,
}

/// The answer of a password reset that was accepted.
pub(crate) fn reset(done: &Done) -> Result<Web, Fault> {
    let passkeys = done.passkeys.iter().map(PasskeyInfo::of).collect();
    Web::json(200, &ResetAnswer { api_keys_ended: done.api_keys_ended, passkeys })
}

#[derive(Serialize)]
pub(crate) struct Removed {
    pub(crate) removed: i64,
}

#[derive(Serialize)]
pub(crate) struct NewSecret<'a> {
    pub(crate) secret: &'a str,
    pub(crate) uri: &'a str,
    pub(crate) api_keys: usize,
    pub(crate) passkeys: usize,
}

#[derive(Serialize)]
pub(crate) struct Challenge<'a> {
    pub(crate) challenge: &'a str,
    pub(crate) rp_id: &'a str,
    pub(crate) user_id: &'a str,
}
