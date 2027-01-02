//! Who sends a request, and whether it may use the route: the credentials (401),
//! the permission (403), the age of the login (401) and the write rule of the
//! session cookie (403).

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use http::header::AUTHORIZATION;
use v2_core::pulse::{SpanKind, Trace};
use v2_core::error::login_too_old;
use v2_core::{Error, Response};
use v2_security::{Access, Authenticator, Binding, Caller, Identity, Refusal, bearer_token, dpop_token};

use crate::app::{App, Clock};
use crate::dpop::{Dpop, Scheme};
use crate::request::Head;
use crate::route::{Bearer, Route};

/// What was checked for one head: the route, and the caller with its access.
/// Takes no places, so it may wait for the body.
pub(crate) struct Grant {
    pub(crate) route: usize,
    pub(crate) caller: Option<Caller>,
    pub(crate) identity: Option<Arc<Identity>>,
    pub(crate) access: Option<Access>,
    /// The thumbprint of the key that the request proved (DPoP).
    pub(crate) proven: Option<Box<str>>,
}

impl App {
    /// Checks the credentials and the permission of a route. Takes no places,
    /// so a transport may call it before it reads the body.
    pub(crate) fn grant(
        &self,
        index: usize,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
        opened: bool,
    ) -> Result<Grant, Response> {
        let route = &self.routes[index];
        let security = trace.map(|trace| trace.span(SpanKind::Security, admission));
        let mut grant = Grant {
            route: index,
            caller: None,
            identity: None,
            access: None,
            proven: None,
        };
        let dpop = self.dpop.as_deref();
        // With DPoP in use, a 401 names both ways to send a token.
        let offered = |response: Response| match dpop {
            Some(_) => Dpop::also_offered(response),
            None => response,
        };
        match &route.auth {
            None => {}
            Some(Bearer::Fixed(auth)) => {
                let (token, scheme) = token_of(route, head, dpop.is_some())?;
                let caller = auth.verify(token).ok_or(Error::UnknownCaller)?;
                Dpop::bound(dpop, head, token, scheme, &Binding::Free, 0, opened)?;
                grant.access = allowed(route, &**auth, caller)?;
                grant.caller = Some(caller);
            }
            Some(Bearer::Identity(auth)) => {
                // On an optional route a wrong token or cookie gives no caller.
                let identity = match token_of(route, head, dpop.is_some()) {
                    Ok((token, scheme)) => match auth.verify(token) {
                        Ok(identity) => {
                            // A token that is used in the wrong way is refused on every route.
                            let now = seconds(self.clock);
                            grant.proven =
                                Dpop::bound(dpop, head, token, scheme, identity.binding(), now, opened)?;
                            Some(identity)
                        }
                        Err(Refusal::Unavailable) => return Err(Error::CallerUnchecked.into()),
                        Err(Refusal::Unknown | Refusal::RanOut) if route.optional => None,
                        Err(Refusal::Unknown | Refusal::RanOut) => return Err(offered(Error::UnknownCaller.into())),
                    },
                    Err(_) if route.optional => None,
                    Err(error) => return Err(offered(error.into())),
                };
                if let Some(identity) = &identity {
                    // A proof was made only for a token of the scheme `DPoP`: a
                    // refusal of that token names the same scheme.
                    let proven = grant.proven.is_some();
                    grant.access = permitted(route, identity, self.clock)
                        .map_err(|response| if proven { Dpop::asks_again(response) } else { response })?;
                }
                grant.identity = identity;
            }
        }
        drop(security);
        if let (Some(trace), Some(pulse)) = (trace, &self.pulse) {
            match (grant.caller, &grant.identity) {
                (Some(caller), _) => trace.tenant(pulse, &caller.tenant),
                (_, Some(identity)) => trace.tenant(pulse, &identity.tenant),
                _ => {}
            }
        }
        // After the credentials, so a request without them still gets its 401.
        self.check_write(&self.routes[grant.route], head.method, head.headers)?;
        Ok(grant)
    }
}

impl App {
    /// What is wrong with the token of a refused head. `None`: nothing, so something else
    /// was asked for, such as a login that is not so old.
    pub(crate) fn token_fault(&self, route: &Route, head: &Head<'_>) -> Option<Refusal> {
        let Some(Bearer::Identity(auth)) = &route.auth else { return Some(Refusal::Unknown) };
        match token_of(route, head, self.dpop.is_some()) {
            Ok((token, _)) => auth.verify(token).err(),
            Err(_) => Some(Refusal::Unknown),
        }
    }
}

/// The token of a request and how it came: of the `Authorization` header, which
/// wins also when it is wrong, else of the cookie of the route. The scheme `DPoP`
/// is read only by an app that checks proofs.
fn token_of<'a>(route: &Route, head: &Head<'a>, proofs: bool) -> Result<(&'a [u8], Scheme), Error> {
    if let Some(cookie) = &route.cookie
        && !head.headers.contains_key(AUTHORIZATION)
    {
        return Ok((cookie.token(head.method, head.headers)?, Scheme::Cookie));
    }
    if let Some(token) = bearer_token(head.headers) {
        return Ok((token, Scheme::Bearer));
    }
    match dpop_token(head.headers) {
        Some(token) if proofs => Ok((token, Scheme::Dpop)),
        _ => Err(Error::UnknownCaller),
    }
}

/// Checks an identity against a route that names a permission or roles. Returns
/// the access when the route uses roles: the token, the roles, then the cap.
pub(crate) fn permitted(route: &Route, identity: &Identity, clock: Clock) -> Result<Option<Access>, Response> {
    let access = match &route.access {
        None => None,
        Some(table) => {
            let access = table.of(&identity.tenant, &identity.user_id, identity.claimed())?;
            Some(match identity.cap() {
                Some(cap) => access.capped(cap),
                None => access,
            })
        }
    };
    if route.permission.as_deref().is_some_and(|name| match &access {
        Some(access) => !access.permits(name),
        None => !identity.permits(name),
    }) {
        return Err(Response::from(Error::Forbidden));
    }
    // Last, so that a caller who may never use the route is not asked to log in again.
    if let Some(max_age) = route.login_age
        && !identity.logged_in_within(max_age, seconds(clock))
    {
        return Err(login_too_old(max_age));
    }
    Ok(access)
}

/// Seconds since 1970.
pub(crate) fn seconds(clock: Clock) -> i64 {
    let since = clock().duration_since(UNIX_EPOCH);
    since.map_or(i64::MAX, |past| i64::try_from(past.as_secs()).unwrap_or(i64::MAX))
}

/// The same for a numbered caller.
fn allowed(route: &Route, auth: &dyn Authenticator, caller: Caller) -> Result<Option<Access>, Response> {
    let access = match &route.access {
        None => None,
        Some(table) => {
            let (tenant, user, claimed) = auth.member(caller).ok_or(Error::Forbidden)?;
            Some(table.of(tenant, user, claimed)?)
        }
    };
    if route.permission.as_deref().is_some_and(|name| match &access {
        Some(access) => !access.permits(name),
        None => !auth.permits(caller, name),
    }) {
        return Err(Response::from(Error::Forbidden));
    }
    // A fixed token stands for no login, so it is never a recent one.
    if let Some(max_age) = route.login_age {
        return Err(login_too_old(max_age));
    }
    Ok(access)
}
