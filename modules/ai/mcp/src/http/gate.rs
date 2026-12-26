//! Who may come in, before the body is read: the origin, the caller, the access
//! permission and the media types.

use super::{Auth, Caller, Request, Web};
use crate::settings::Config;

/// A page of a browser may call only from an allowed origin. A client that is no
/// browser sends no `Origin`.
pub(crate) fn origin_allowed(config: &Config, request: &Request<'_>) -> bool {
    match request.header("origin") {
        Ok(None) => true,
        Ok(Some(origin)) => config.origins.iter().any(|allowed| allowed.eq_ignore_ascii_case(origin)),
        Err(_) => false,
    }
}

/// The caller of a request that may go on.
///
/// # Errors
/// The answer of a refused request: 403 for an origin or a missing permission,
/// 401 without a caller, 415 and 406 for the media types.
pub(crate) fn check<'r, 'a>(config: &Config, auth: &Auth, request: &'r Request<'a>) -> Result<&'r Caller<'a>, Web> {
    if !origin_allowed(config, request) {
        return Err(Web::empty(403));
    }
    let Some(caller) = &request.caller else {
        return Err(Web::challenge(401, auth.unknown.clone()));
    };
    if config.permission.as_deref().is_some_and(|needed| !caller.permits(needed)) {
        return Err(Web::challenge(403, auth.forbidden.clone()));
    }
    let json = request
        .header("content-type")
        .is_ok_and(|value| value.is_some_and(|value| media(value).eq_ignore_ascii_case("application/json")));
    if !json {
        return Err(Web::empty(415));
    }
    let accepts = |wanted: &str| {
        request
            .values("accept")
            .flat_map(|value| value.split(','))
            .any(|value| media(value).eq_ignore_ascii_case(wanted))
    };
    if !accepts("application/json") || !accepts("text/event-stream") {
        return Err(Web::empty(406));
    }
    Ok(caller)
}

/// A media type without its parameters.
fn media(value: &str) -> &str {
    value.split(';').next().unwrap_or_default().trim()
}
