//! Who may open a session, and whether the caller still may.

use std::sync::Arc;

use http::header::{AUTHORIZATION, ORIGIN, SEC_WEBSOCKET_VERSION, UPGRADE};
use http::{HeaderValue, StatusCode};
use v2_core::{Error, Response};
use v2_security::{Refusal, has_cookie};

use super::SessionRule;
use crate::app::App;
use crate::request::{Call, Head};
use crate::route::Route;
use crate::service::Still;

/// The answer to a request that is no upgrade, on a session route.
pub(crate) fn upgrade_needed() -> Response {
    Response::empty(StatusCode::UPGRADE_REQUIRED)
        .header(UPGRADE, HeaderValue::from_static("websocket"))
        .header(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"))
}

impl App {
    fn session_route(&self, head: &Head<'_>) -> Result<(&Route, Arc<SessionRule>), Response> {
        let (methods, _) = self.router.find(head.path).ok_or(Error::NotFound)?;
        let index = methods.find(head.method).ok_or(Error::NotFound)?;
        let route = &self.routes[index];
        let rule = route.session.clone().ok_or(Error::NotFound)?;
        Ok((route, rule))
    }

    /// A browser names its page in `Origin`, which must be allowed. A cookie
    /// is sent by the browser on its own, so with one the header must be there.
    pub(crate) fn opening(&self, head: &Head<'_>) -> Result<(Call, Arc<SessionRule>), Response> {
        let (route, rule) = self.session_route(head)?;
        let cookie = !head.headers.contains_key(AUTHORIZATION)
            && route.cookie.as_ref().is_some_and(|login| has_cookie(head.headers, &login.name));
        if head.headers.contains_key(ORIGIN) {
            if !rule.origins.allows(head.headers) {
                return Err(Error::Forbidden.into());
            }
        } else if cookie {
            return Err(Error::Forbidden.into());
        }
        let mut call = self.admit_head(head, None, None)?;
        // A refused upgrade gets the answer of the engine, also with `@on_error(Invalid)`:
        // a session never starts without its values.
        if let Some(refusal) = call.refusal.take() {
            return Err(*refusal);
        }
        Ok((call, rule))
    }

    pub(crate) fn rechecked(&self, head: &Head<'_>, known: bool) -> Result<(), Response> {
        let (methods, _) = self.router.find(head.path).ok_or(Error::NotFound)?;
        let index = methods.find(head.method).ok_or(Error::NotFound)?;
        let grant = self.grant(index, head, None, None, true)?;
        // A public route takes a token that has ended as no caller. The handler
        // still holds the one who opened the session, so that is an end too.
        if known && grant.identity.is_none() && grant.caller.is_none() {
            return Err(Error::UnknownCaller.into());
        }
        Ok(())
    }

    /// The caller of an answer that is still being sent: the same checks as for a
    /// session, but time alone takes nothing away. A token that only ran out does not cut
    /// the answer at once, and a login that grew too old for the route (`fresh`) not at all.
    pub(crate) fn sending(&self, head: &Head<'_>) -> Still {
        let status = match self.rechecked(head, true) {
            Ok(()) => return Still::Allowed,
            Err(refusal) => refusal.status,
        };
        let route = self.router.find(head.path).and_then(|(methods, _)| methods.find(head.method));
        match (status, route) {
            (StatusCode::SERVICE_UNAVAILABLE, _) => Still::Unjudged,
            (StatusCode::UNAUTHORIZED, Some(index)) => match self.token_fault(&self.routes[index], head) {
                None => Still::Allowed,
                Some(Refusal::RanOut) => Still::RanOut,
                Some(Refusal::Unavailable) => Still::Unjudged,
                Some(Refusal::Unknown) => Still::Ended,
            },
            _ => Still::Ended,
        }
    }
}
