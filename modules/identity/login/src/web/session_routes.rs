//! Sign up, log in and out, refresh and the password.

use std::sync::Arc;

use crate::fault::Fault;
use crate::flows::{reset, session, sign_in, sign_up};
use crate::secret::Secret;
use crate::state::State;
use crate::web::reply::Web;
use crate::web::request::Request;
use crate::web::{answers, bodies, caller};

/// The refresh token of the cookie, on the routes of a website.
fn cookie_token(state: &State, request: &Request<'_>) -> Result<Secret, Fault> {
    if !state.config.cookie {
        return Err(Fault::NotFound);
    }
    Ok(request.refresh_cookie.clone().unwrap_or_default())
}

pub(crate) async fn answer(state: &Arc<State>, request: &Request<'_>, path: &str) -> Result<Web, Fault> {
    if request.method != "POST" {
        return Err(Fault::NotFound);
    }
    let address = request.address.as_deref();
    match path {
        "sign-up" => {
            if !state.config.sign_up {
                return Err(Fault::NotFound);
            }
            let body: bodies::NewAccount = bodies::read(request)?;
            let key = caller::key(&state.config, request)?;
            match sign_up::sign_up(state, &body.username, &body.password, key).await? {
                Some(tokens) => answers::tokens(state, request, &tokens),
                None => Ok(Web::empty(202)),
            }
        }
        "confirm" => {
            let body: bodies::Confirm = bodies::read(request)?;
            sign_up::confirm(state, body.token.expose(), &body.password).await?;
            Ok(Web::empty(204))
        }
        "login" => {
            let body: bodies::Credentials = bodies::read(request)?;
            let key = caller::key(&state.config, request)?;
            let code = body.code.expose();
            let tokens = sign_in::log_in(state, &body.username, &body.password, code, address, key).await?;
            answers::tokens(state, request, &tokens)
        }
        // With the token in the body: no cookie is read or set, so a client that is
        // no browser can use these.
        "refresh" => {
            let body: bodies::Refresh = bodies::read(request)?;
            let key = caller::body_key(&state.config, request)?;
            answers::tokens_in_body(&session::refresh(state, body.refresh_token.expose(), key).await?)
        }
        "logout" => {
            let body: bodies::Refresh = bodies::read(request)?;
            let key = caller::proven(&state.config, request);
            session::log_out(state, body.refresh_token.expose(), key).await?;
            Ok(Web::empty(204))
        }
        "web/refresh" => {
            let token = cookie_token(state, request)?;
            answers::tokens(state, request, &session::refresh(state, token.expose(), None).await?)
        }
        "web/logout" => {
            let token = cookie_token(state, request)?;
            session::log_out(state, token.expose(), None).await?;
            Ok(answers::logged_out(state))
        }
        "logout-all" => {
            let caller = caller::caller(request)?;
            session::log_out_all(state, &caller).await?;
            Ok(answers::logged_out(state))
        }
        "password" => {
            let caller = caller::caller(request)?;
            let body: bodies::PasswordChange = bodies::read(request)?;
            let key = caller::key(&state.config, request)?;
            let code = body.code.expose();
            let tokens = sign_in::change_password(state, &caller, &body.old, &body.new, code, address, key).await?;
            answers::tokens(state, request, &tokens)
        }
        "password/forgot" => {
            let body: bodies::Forgot = bodies::read(request)?;
            reset::forgot(state, &body.username)?;
            Ok(Web::empty(204))
        }
        "password/reset" => {
            let body: bodies::Confirm = bodies::read(request)?;
            answers::reset(&reset::reset(state, body.token.expose(), &body.password, address).await?)
        }
        _ => Err(Fault::NotFound),
    }
}
