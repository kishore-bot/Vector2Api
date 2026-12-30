//! Two-step login and passkeys.

use std::sync::Arc;

use crate::fault::Fault;
use crate::flows::{passkeys, two_step};
use crate::secret::Secret;
use crate::state::State;
use crate::web::reply::Web;
use crate::web::request::Request;
use crate::web::{answers, bodies, caller};

fn challenge(challenge: &passkeys::Challenge) -> Result<Web, Fault> {
    let shown = answers::Challenge {
        challenge: &challenge.challenge,
        rp_id: &challenge.rp_id,
        user_id: &challenge.user_id,
    };
    Web::json(200, &shown)
}

pub(crate) async fn answer(state: &Arc<State>, request: &Request<'_>, path: &str) -> Result<Web, Fault> {
    let totp = state.config.totp;
    let keys = !state.config.passkeys.is_empty();
    let address = request.address.as_deref();
    match (request.method, path) {
        ("POST", "totp") if totp => {
            let caller = caller::caller(request)?;
            let body: bodies::Password = bodies::read(request)?;
            let new = two_step::start(state, &caller, &body.password, address).await?;
            let shown = answers::NewSecret {
                secret: new.secret.expose(),
                uri: new.uri.expose(),
                api_keys: new.api_keys,
                passkeys: new.passkeys,
            };
            Web::json(200, &shown)
        }
        ("POST", "totp/confirm") if totp => {
            let caller = caller::caller(request)?;
            let body: bodies::Code = bodies::read(request)?;
            let codes = two_step::confirm(state, &caller, body.code.expose(), address).await?;
            Web::json(200, &codes.iter().map(Secret::expose).collect::<Vec<_>>())
        }
        ("POST", "totp/off") if totp => {
            let caller = caller::caller(request)?;
            let body: bodies::PasswordAndCode = bodies::read(request)?;
            two_step::stop(state, &caller, &body.password, body.code.expose(), address).await?;
            Ok(Web::empty(204))
        }
        ("POST", "passkeys/options") if keys => {
            let caller = caller::caller(request)?;
            let body: bodies::PasswordMaybeCode = bodies::read(request)?;
            let (password, code) = (&body.password, body.code.expose());
            challenge(&passkeys::register_options(state, &caller, password, code, address).await?)
        }
        ("POST", "passkeys") if keys => {
            let caller = caller::caller(request)?;
            let body: bodies::NewPasskey = bodies::read(request)?;
            let made =
                passkeys::register(state, &caller, &body.name, &body.client_data, &body.attestation).await?;
            Web::json(200, &answers::PasskeyInfo::of(&made))
        }
        ("GET", "passkeys") if keys => {
            let caller = caller::caller(request)?;
            let all = passkeys::list(state, &caller).await?;
            Web::json(200, &all.iter().map(answers::PasskeyInfo::of).collect::<Vec<_>>())
        }
        ("DELETE", "passkeys") if keys => {
            let caller = caller::caller(request)?;
            let id = request.query_value("id").ok_or_else(|| Fault::invalid("name the passkey: ?id=..."))?;
            passkeys::remove(state, &caller, id).await?;
            Ok(Web::empty(204))
        }
        ("POST", "passkeys/login/options") if keys => challenge(&passkeys::login_options(state, address).await?),
        ("POST", "passkeys/login") if keys => {
            let body: bodies::PasskeyLogin = bodies::read(request)?;
            let given = passkeys::Assertion {
                credential_id: &body.credential_id,
                client_data: &body.client_data,
                authenticator_data: &body.authenticator_data,
                signature: &body.signature,
            };
            let key = caller::key(&state.config, request)?;
            answers::tokens(state, request, &passkeys::log_in(state, &given, key).await?)
        }
        _ => Err(Fault::NotFound),
    }
}
