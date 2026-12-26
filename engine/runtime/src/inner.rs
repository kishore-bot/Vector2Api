//! A call from a module to a route of the app (`engine.call/1`). It takes the same
//! checks as a request from outside, in the same order and from the same code, for
//! a caller that the engine verified before.
//!
//! It takes no place of the tenant: the request that asks already holds one for the
//! same tenant, and a second one could wait for it. The rates count, else a loop in
//! a module would go around them.

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, StatusCode};
use v2_core::error::{error_response, too_many};
use v2_core::{Error, Response};
use v2_security::{Access, Authenticator, Caller};

use crate::admission::{Holds, assemble, body_type, pacing, values_of};
use crate::app::App;
use crate::request::{Call, Head};
use crate::route::{Bearer, Route};

/// The parts of the request that a module call makes from its input.
pub struct InnerParts {
    /// The path values in the order of the path, not encoded.
    pub path: Vec<Box<str>>,
    /// The query string, encoded.
    pub query: String,
    /// The JSON body, or nothing.
    pub body: Vec<u8>,
}

impl App {
    /// Checks a call from a module to route `index`, as a request from outside would
    /// be checked. `caller` is the verified caller of the request that asks, or None.
    /// `parts` is asked only when the caller may use the route, so a refusal says
    /// nothing about its parameters. The result goes to `App::run`.
    ///
    /// The gate of the route is taken as a try, never a wait.
    ///
    /// # Errors
    /// The same refusals as a request from outside, with the same codes. A stream
    /// route, and input that is not one object, give a 400.
    pub fn admit_inner(
        &self,
        index: usize,
        caller: Option<Caller>,
        parts: impl FnOnce() -> Result<InnerParts, String>,
    ) -> Result<(Call, Bytes), Response> {
        let route = self.routes.get(index).ok_or_else(|| Response::from(Error::NotFound))?;
        if route.streams {
            return Err(refuse("this route is a stream, which a module cannot call"));
        }
        let (caller, access) = match (&route.auth, caller) {
            (None, _) => (None, None),
            (Some(Bearer::Fixed(auth)), Some(caller)) => (Some(caller), allowed(route, &**auth, caller)?),
            (Some(Bearer::Fixed(_)), None) if route.optional => (None, None),
            (Some(Bearer::Fixed(_)), None) => return Err(Response::from(Error::UnknownCaller)),
            (Some(Bearer::Identity(_)), _) => {
                return Err(refuse("a module cannot call a route that takes a live identity yet"));
            }
        };
        if let (Some(tenants), Some(caller)) = (&route.tenants, caller) {
            tenants.take_rate(caller.tenant).map_err(|wait| too_many(wait.0))?;
        }
        let mut permits = [None, None, None];
        for (at, gate) in [&route.outer_gate, &route.gate].into_iter().enumerate() {
            if let Some(gate) = gate {
                permits[at + 1] = Some(gate.enter().ok_or_else(|| Response::from(Error::Busy))?);
            }
        }
        let parts = parts().map_err(|message| refuse(&message))?;
        let mut headers = HeaderMap::new();
        if route.body_type.is_some() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        let head = Head {
            method: &route.method,
            path: &route.path,
            query: &parts.query,
            headers: &headers,
            peer: None,
        };
        let values = values_of(route, &head, parts.path, None, None)?;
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
        let call = assemble(index, route, &head, None, holds, values);
        Ok((call, Bytes::from(parts.body)))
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
