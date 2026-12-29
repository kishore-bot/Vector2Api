//! `GET /auth/oidc/login?provider=NAME&return_to=/page` and `POST
//! /auth/oidc/logout`.

use std::time::Instant;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::fill;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use v2_identity::unix_now;
use v2_sdk::{Args, Error, Reply};
use zeroize::Zeroizing;

use super::form::join;
use super::request::Request;
use super::session::Pending;
use super::web::{self, PENDING_COOKIE, SESSION_COOKIE, cookie};
use super::{Login, LoginState};
use crate::settings::local_path;
use crate::state::State;

/// The time to sign in at the provider.
const LOGIN_SECONDS: u64 = 600;

/// 32 random bytes: 43 characters, the shortest PKCE verifier (RFC 7636).
pub(crate) fn random() -> Result<String, Error> {
    let mut bytes = [0; 32];
    fill(&mut bytes).map_err(|_| Error::failed("oidc", "the system gave no random bytes"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()))
}

impl LoginState {
    /// The address at the provider, and the value of the cookie.
    fn begin(&self, login: &Login, endpoint: &str, return_to: String, now: u64) -> Result<(String, String), Error> {
        let pending = Pending {
            provider: login.name.clone(),
            state: random()?,
            nonce: Zeroizing::new(random()?),
            verifier: Zeroizing::new(random()?),
            return_to,
            until: now.saturating_add(LOGIN_SECONDS),
        };
        let challenge = challenge(&pending.verifier);
        let query = join(&[
            ("response_type", "code"),
            ("client_id", &login.client_id),
            ("redirect_uri", &login.redirect_uri),
            ("scope", &login.scopes),
            ("state", &pending.state),
            ("nonce", &pending.nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let mark = if endpoint.contains('?') { '&' } else { '?' };
        Ok((format!("{endpoint}{mark}{query}"), self.seal_pending(&pending)?))
    }
}

pub(crate) fn start(state: &State, args: Args<'_>) -> Result<Reply, Error> {
    let request = Request::read(args)?;
    let Some(login) = &state.login else {
        return Ok(web::not_set_up());
    };
    if !login.rate.allow(request.address(), unix_now()) {
        return Ok(web::too_many());
    }
    let return_to = request.param("return_to").unwrap_or(&login.after_login);
    let provider = login.provider(request.param("provider"));
    let (Some(provider), true) = (provider, request.readable && local_path(return_to)) else {
        let message = "Name a configured provider, and a return_to that is a path of this app.";
        return Ok(web::refusal(400, "E_VALIDATION", message, []));
    };
    let Ok(loaded) = provider.verifier.keys.current(Instant::now()) else {
        return Ok(web::unavailable());
    };
    let Some(endpoint) = loaded.metadata.as_ref().and_then(|found| found.authorization_endpoint.as_deref()) else {
        return Ok(web::unavailable());
    };
    let (location, sealed) = login.begin(provider, endpoint, return_to.to_owned(), unix_now())?;
    Ok(web::redirect(location, [cookie(PENDING_COOKIE, &sealed, LOGIN_SECONDS)]))
}

/// `scheme://authority` of a URL.
pub(crate) fn origin_of(url: &str) -> &str {
    let after = url.find("://").map_or(0, |at| at + 3);
    let end = url[after..].find(['/', '?']).map_or(url.len(), |at| after + at);
    &url[..end]
}

/// Ends the session in this browser. Only a page of this app may ask.
pub(crate) fn logout(state: &State, args: Args<'_>) -> Result<Reply, Error> {
    let request = Request::read(args)?;
    let Some(login) = &state.login else {
        return Ok(web::not_set_up());
    };
    let ours = request.header("origin").is_some_and(|origin| {
        login.providers.iter().any(|one| origin_of(&one.redirect_uri).eq_ignore_ascii_case(origin))
    });
    if !ours {
        return Ok(web::refusal(403, "E_FORBIDDEN", "Log out from a page of this app.", []));
    }
    Ok(web::done([cookie(SESSION_COOKIE, "", 0)]))
}
