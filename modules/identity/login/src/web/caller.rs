//! Who calls, and whether another website may be making the browser call.

use crate::fault::Fault;
use crate::flows::Caller;
use crate::settings::{Config, Dpop};
use crate::web::request::Request;

const NO_PROOF: Fault = Fault::Proof("This app gives tokens only to a key: send a DPoP proof (header DPoP).");
const OTHER_SITE: Fault = Fault::Forbidden("This website may not do that.");

/// The engine checks the `Origin` of a request that carries a cookie. Here, with
/// cookies on: no other website may log a browser in, so an `Origin` that is sent
/// must be listed, and the refresh cookie needs one. A client that is no browser
/// sends none. A verified caller was checked by the engine.
pub(crate) fn check_site(config: &Config, request: &Request<'_>) -> Result<(), Fault> {
    if request.two_origins {
        return Err(OTHER_SITE);
    }
    if !config.cookie || request.asker.is_some() {
        return Ok(());
    }
    let listed = request.origin.map(|origin| config.origins.iter().any(|known| known == origin));
    match listed {
        Some(true) => Ok(()),
        None if request.refresh_cookie.is_none() || matches!(request.method, "GET" | "HEAD") => Ok(()),
        _ => Err(OTHER_SITE),
    }
}

/// The key that new tokens of this request are bound to. With `required` tokens
/// in a body are never made without one; cookies of a browser stay as they are.
pub(crate) fn key<'a>(config: &Config, request: &Request<'a>) -> Result<Option<&'a str>, Fault> {
    let cookies = config.cookie && request.origin.is_some();
    match (config.dpop, request.proven) {
        (Dpop::Off, _) => Ok(None),
        (_, Some(proven)) => Ok(Some(proven)),
        (Dpop::Required, None) if !cookies => Err(NO_PROOF),
        _ => Ok(None),
    }
}

/// The key of a refresh or a logout with the token in the body. A request that
/// only ends a session needs none for a token that has none.
pub(crate) fn proven<'a>(config: &Config, request: &Request<'a>) -> Option<&'a str> {
    request.proven.filter(|_| config.dpop != Dpop::Off)
}

/// For a new pair of tokens in a body.
pub(crate) fn body_key<'a>(config: &Config, request: &Request<'a>) -> Result<Option<&'a str>, Fault> {
    match (config.dpop, proven(config, request)) {
        (Dpop::Required, None) => Err(NO_PROOF),
        (_, proven) => Ok(proven),
    }
}

/// The caller of a route that needs one, as the engine verified it: a bearer token,
/// or the access cookie (`[auth]` of module.toml).
pub(crate) fn caller(request: &Request<'_>) -> Result<Caller, Fault> {
    let asker = request.asker.as_ref().ok_or(Fault::Unauthorized)?;
    Ok(Caller {
        tenant: asker.tenant.to_owned(),
        user: asker.user.to_owned(),
        limited: asker.limited,
        permissions: asker.permissions.clone(),
    })
}
