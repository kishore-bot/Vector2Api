//! Who sends a request, and whether it may use the route: the credentials (401),
//! the permission (403), the age of the login (401) and the write rule of the
//! session cookie (403).

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use http::header::AUTHORIZATION;
use v2_core::pulse::{SpanKind, Trace};
use v2_core::error::login_too_old;
use v2_core::{Error, Response};
use v2_security::{Access, Authenticator, Caller, Identity, Refusal, bearer_token};

use crate::app::{App, Clock};
use crate::request::Head;
use crate::route::{Bearer, Route};

/// What was checked for one head: the route, and the caller with its access.
/// Takes no places, so it may wait for the body.
pub(crate) struct Grant {
    pub(crate) route: usize,
    pub(crate) caller: Option<Caller>,
    pub(crate) identity: Option<Arc<Identity>>,
    pub(crate) access: Option<Access>,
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
    ) -> Result<Grant, Response> {
        let route = &self.routes[index];
        let security = trace.map(|trace| trace.span(SpanKind::Security, admission));
        let mut grant = Grant {
            route: index,
            caller: None,
            identity: None,
            access: None,
        };
        match &route.auth {
            None => {}
            Some(Bearer::Fixed(auth)) => {
                let token = token_of(route, head)?;
                let caller = auth.verify(token).ok_or(Error::UnknownCaller)?;
                grant.access = allowed(route, &**auth, caller)?;
                grant.caller = Some(caller);
            }
            Some(Bearer::Identity(auth)) => {
                // On an optional route a wrong token or cookie gives no caller.
                let identity = match token_of(route, head) {
                    Ok(token) => match auth.verify(token) {
                        Ok(identity) => Some(identity),
                        Err(Refusal::Unavailable) => return Err(Error::CallerUnchecked.into()),
                        Err(Refusal::Unknown) if route.optional => None,
                        Err(Refusal::Unknown) => return Err(Error::UnknownCaller.into()),
                    },
                    Err(_) if route.optional => None,
                    Err(error) => return Err(error.into()),
                };
                if let Some(identity) = &identity {
                    grant.access = permitted(route, identity, self.clock)?;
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
        self.check_write(head.method, head.headers)?;
        Ok(grant)
    }
}

/// The token of a request: of the `Authorization` header, which wins also when it
/// is wrong, else of the cookie of the route.
fn token_of<'a>(route: &Route, head: &Head<'a>) -> Result<&'a [u8], Error> {
    match &route.cookie {
        Some(cookie) if !head.headers.contains_key(AUTHORIZATION) => {
            cookie.token(head.method, head.headers)
        }
        _ => bearer_token(head.headers).ok_or(Error::UnknownCaller),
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
fn seconds(clock: Clock) -> i64 {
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
