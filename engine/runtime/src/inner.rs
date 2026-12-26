//! A call from a module to a route of the app (`engine.call/1`). It takes the same
//! checks as a request from outside, in the same order, for a caller that the
//! engine verified before. It takes no place of the tenant: the request that asks
//! already holds one for the same tenant, and a second one could wait for it.

use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, StatusCode};
use v2_core::error::error_response;
use v2_core::{Error, Response};
use v2_security::{Access, Authenticator, Caller};

use crate::admission::{Holds, assemble, body_type, pacing, values_of};
use crate::app::App;
use crate::request::{Call, Head};
use crate::route::{Bearer, Route};

impl App {
    /// Checks a call from a module to route `index`, as a request from outside would
    /// be checked. `caller` is the verified caller of the request that asks, or None
    /// for a public route. The body is run by the caller, with `App::run`.
    ///
    /// The gate of the route is taken as a try, never a wait. The tenant's place is
    /// not taken again. A route with path or query values, or a stream, is refused:
    /// a module cannot send those yet.
    ///
    /// # Errors
    /// The same refusals as a request from outside, with the same codes.
    pub fn admit_inner(&self, index: usize, caller: Option<Caller>) -> Result<Call, Response> {
        let route = self.routes.get(index).ok_or_else(|| Response::from(Error::NotFound))?;
        if route.streams || !route.path_params.is_empty() {
            return Err(refuse("this route has path values or streams, which a module cannot send yet"));
        }
        let (caller, access) = match (&route.auth, caller) {
            (None, _) => (None, None),
            (Some(Bearer::Fixed(auth)), Some(caller)) => (Some(caller), allowed(route, &**auth, caller)?),
            (Some(Bearer::Fixed(_)), None) => return Err(Response::from(Error::UnknownCaller)),
            (Some(Bearer::Identity(_)), _) => {
                return Err(refuse("a module cannot call a route that takes a live identity yet"));
            }
        };
        let mut permits = [None, None];
        if let Some(gate) = &route.gate {
            permits[1] = Some(gate.enter().ok_or_else(|| Response::from(Error::Busy))?);
        }
        let mut headers = HeaderMap::new();
        if route.body_type.is_some() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        let head = Head {
            method: &route.method,
            path: &route.path,
            query: "",
            headers: &headers,
            peer: None,
        };
        let values = values_of(route, &head, Vec::new(), None, None)?;
        body_type(route, &head)?;
        let adaptive_permit = pacing(route, caller, None, None)?;
        let holds = Holds {
            caller,
            identity: None,
            access,
            permits,
            adaptive_permit,
            client: None,
        };
        Ok(assemble(index, route, &head, None, holds, values))
    }
}

/// Checks a verified caller against a route that names a permission or roles.
/// Returns the caller's access when the route uses roles.
pub(crate) fn allowed(route: &Route, auth: &dyn Authenticator, caller: Caller) -> Result<Option<Access>, Response> {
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
    Ok(access)
}

/// A refusal that the module may show: a 400 with the given words.
fn refuse(message: &str) -> Response {
    error_response(StatusCode::BAD_REQUEST, "E_VALIDATION", message, &[])
}
