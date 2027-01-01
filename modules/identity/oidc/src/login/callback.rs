//! `GET /auth/oidc/callback`: the answer of the provider comes back.

use std::time::Instant;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use v2_identity::{Identity, Refusal, Token, unix_now};
use v2_sdk::{Call, Error, Level, Reply, Work};
use zeroize::Zeroizing;

use super::request::Request;
use super::session::{MAX_COOKIE, Pending, Session};
use super::web::{self, PENDING_COOKIE, SESSION_COOKIE, cookie};
use super::{Login, LoginState, SESSION_PREFIX, exchange};
use crate::state::State;

const MAX_CODE: usize = 2048;

/// What may go on to the token endpoint.
pub(crate) struct Accepted<'a> {
    pub(crate) login: &'a Login,
    pub(crate) pending: Pending,
    pub(crate) endpoint: String,
    pub(crate) code: Zeroizing<String>,
}

/// Compared without a hint of where two texts differ.
fn same(a: &str, b: &str) -> bool {
    verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

fn gone() -> [String; 1] {
    [cookie(PENDING_COOKIE, "", 0)]
}

fn refused(message: &str) -> Reply {
    web::refusal(400, "E_VALIDATION", message, [])
}

impl LoginState {
    /// Everything that is checked before the provider is called.
    pub(crate) fn accept<'a>(&'a self, request: &Request, now: u64) -> Result<Accepted<'a>, Reply> {
        let again = "This login is not valid any more. Start it again.";
        // Before anything is remembered or sent to the provider.
        if !self.rate.allow(request.address(), now) {
            return Err(web::too_many());
        }
        let header = format!("cookie:{PENDING_COOKIE}");
        let pending = request
            .header(&header)
            .and_then(|value| self.pending(value.as_bytes(), now))
            .ok_or_else(|| refused(again))?;
        let login = self.provider(Some(&pending.provider)).ok_or_else(|| refused(again))?;
        // `state` binds the answer to this browser.
        if !request.readable || !request.param("state").is_some_and(|state| same(state, &pending.state)) {
            return Err(refused(again));
        }
        // Against a mix-up of providers: the redirect_uri of this provider, ...
        let own = login.redirect_uri.split_once('?').map(|(_, query)| query).unwrap_or_default();
        let own = super::form::decode_query(own).ok_or_else(|| refused(again))?;
        // With several logins the answer must also name this one, whatever its redirect_uri says.
        let wrong_name = self.providers.len() > 1 && request.param("provider") != Some(&login.name);
        if wrong_name || own.iter().any(|(name, value)| request.param(name) != Some(value)) {
            return Err(refused(again));
        }
        // ... and the issuer in the answer (RFC 9207).
        let loaded = login.verifier.keys.current(Instant::now()).map_err(|_| web::unavailable())?;
        let metadata = loaded.metadata.as_ref().ok_or_else(web::unavailable)?;
        match request.param("iss") {
            Some(issuer) if issuer != login.verifier.policy.issuer => return Err(refused(again)),
            None if metadata.iss_in_answer => return Err(refused(again)),
            _ => {}
        }
        if !self.used.take(&pending.state, pending.until, now) {
            return Err(refused(again));
        }
        if request.param("error").is_some() {
            let message = "The provider did not sign you in.";
            return Err(web::refusal(401, "E_UNAUTHENTICATED", message, gone()));
        }
        let code = request
            .param("code")
            .filter(|code| (1..=MAX_CODE).contains(&code.len()))
            .ok_or_else(|| web::refusal(400, "E_VALIDATION", again, gone()))?;
        let code = Zeroizing::new(code.to_owned());
        let endpoint = metadata.token_endpoint.clone().ok_or_else(web::unavailable)?;
        Ok(Accepted { login, pending, endpoint, code })
    }

    /// Verifies the ID token of this login: signature, claims and `nonce`.
    pub(crate) fn check_id_token(login: &Login, token: &str, nonce: &str, now: u64) -> Result<Identity, Refusal> {
        let token = Token::parse(token.as_bytes()).ok_or(Refusal::Unauthenticated)?;
        let verified = login.verifier.verify(&token, now)?;
        let found = verified.claims.get("nonce").and_then(|value| value.as_str());
        if !found.is_some_and(|found| same(found, nonce)) {
            return Err(Refusal::Unauthenticated);
        }
        Ok(verified.identity)
    }

    /// The session cookie and the way back into the app.
    pub(crate) fn finish(
        &self,
        issuer: &str,
        identity: Identity,
        return_to: String,
        now: u64,
        log: impl FnOnce(&str),
    ) -> Result<Reply, Error> {
        let session = Session {
            tenant: identity.tenant,
            user: identity.user,
            permissions: identity.permissions,
            until: now.saturating_add(self.session_seconds),
            issuer: issuer.to_owned(),
        };
        let mut value = String::from_utf8_lossy(SESSION_PREFIX).into_owned();
        value.push_str(&self.seal_session(&session)?);
        if value.len() > MAX_COOKIE {
            log("oidc: a session is too large for a cookie. Give the user fewer permissions in permissions_claim");
            let message = "The session does not fit into a cookie. The server log says more.";
            return Ok(web::refusal(500, "E_INTERNAL", message, gone()));
        }
        let cookies = [cookie(SESSION_COOKIE, &value, self.session_seconds), cookie(PENDING_COOKIE, "", 0)];
        Ok(web::redirect(return_to, cookies))
    }
}

pub(crate) fn callback(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let request = Request::read(call.args()?)?;
        let Some(logins) = &state.login else {
            return Ok(web::not_set_up());
        };
        let accepted = match logins.accept(&request, unix_now()) {
            Ok(accepted) => accepted,
            Err(reply) => return Ok(reply),
        };
        let Accepted { login, pending, endpoint, code } = accepted;
        let token = match exchange::id_token(login, &endpoint, &code, &pending.verifier).await {
            Ok(token) => token,
            Err(why) => {
                state.host.log(Level::Warn, &format!("oidc: {why}"));
                let message = "The provider did not finish the login. Try again.";
                return Ok(web::refusal(502, "E_UNAVAILABLE", message, gone()));
            }
        };
        let now = unix_now();
        match LoginState::check_id_token(login, &token, &pending.nonce, now) {
            Ok(identity) => {
                let log = |why: &str| state.host.log(Level::Error, why);
                logins.finish(&login.verifier.policy.issuer, identity, pending.return_to, now, log)
            }
            Err(Refusal::Unavailable) => Ok(web::unavailable()),
            Err(Refusal::Unauthenticated | Refusal::RanOut) => {
                let message = "oidc: the ID token was refused. Check issuer, client_id and the claim settings \
                               (with user_claim = \"email\" the token must say email_verified, see require_email_verified)";
                state.host.log(Level::Warn, message);
                Ok(web::refusal(401, "E_UNAUTHENTICATED", "The login was not accepted.", gone()))
            }
        }
    })
}
