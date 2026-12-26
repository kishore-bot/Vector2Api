//! Who calls, and whether another website may be making the browser call.

use crate::fault::Fault;
use crate::flows::Caller;
use crate::settings::Config;
use crate::web::request::Request;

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
