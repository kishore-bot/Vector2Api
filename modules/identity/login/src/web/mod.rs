//! The web paths: what comes in, who calls, and what goes out.

mod account_routes;
mod answers;
mod bodies;
mod caller;
pub(crate) mod cookies;
mod factor_routes;
pub(crate) mod reply;
pub(crate) mod request;
mod session_routes;
mod well_known;

use std::sync::Arc;

use v2_sdk::Level;

use crate::fault::Fault;
use crate::state::State;
pub(crate) use self::well_known::MAX_AGE;
use self::reply::Web;
use self::request::Request;

/// Answers one request of a web path. Only what the settings switch on answers;
/// the rest is 404.
pub(crate) async fn answer(state: &Arc<State>, request: &Request<'_>) -> Web {
    match route(state, request).await {
        Ok(web) => web,
        Err(fault) => {
            if let Fault::Internal(text) = &fault {
                (state.log)(Level::Error, &format!("login: {text}"));
            }
            Web::fault(&fault)
        }
    }
}

async fn route(state: &Arc<State>, request: &Request<'_>) -> Result<Web, Fault> {
    // Public and read by other servers: no caller and no rule of a website.
    if let Some(name) = request.path.strip_prefix("/.well-known/") {
        return well_known::answer(state, request, name);
    }
    caller::check_site(&state.config, request)?;
    let path = request.path.strip_prefix("/auth/").ok_or(Fault::NotFound)?;
    match path {
        "sign-up" | "confirm" | "login" | "refresh" | "logout" | "logout-all" | "password"
        | "password/forgot" | "password/reset" | "web/refresh" | "web/logout" => session_routes::answer(state, request, path).await,
        "me" | "keys" | "keys/all" => account_routes::answer(state, request, path).await,
        _ => factor_routes::answer(state, request, path).await,
    }
}
