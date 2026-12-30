//! Who am I, and the API keys.

use std::sync::Arc;

use crate::fault::Fault;
use crate::flows::{api_keys, own};
use crate::state::State;
use crate::web::reply::Web;
use crate::web::request::Request;
use crate::web::{answers, bodies, caller};

pub(crate) async fn answer(state: &Arc<State>, request: &Request<'_>, path: &str) -> Result<Web, Fault> {
    match (request.method, path) {
        ("GET", "me") => {
            let caller = caller::caller(request)?;
            let account = own(state, &caller).await?;
            Web::json(200, &answers::Me::of(&account, &caller.permissions))
        }
        ("POST", "keys") if state.config.api_keys => {
            let caller = caller::caller(request)?;
            let body: bodies::KeyRequest = bodies::read(request)?;
            let new = api_keys::NewKey {
                name: &body.name,
                permissions: &body.permissions,
                expires_in: &body.expires_in,
            };
            let address = request.address.as_deref();
            let (password, code) = (&body.password, body.code.expose());
            let (key, row) = api_keys::create(state, &caller, password, code, new, address).await?;
            Web::json(200, &answers::CreatedKey { key: key.expose(), info: answers::KeyInfo::of(&row) })
        }
        ("GET", "keys") if state.config.api_keys => {
            let caller = caller::caller(request)?;
            let keys = api_keys::list(state, &caller).await?;
            Web::json(200, &keys.iter().map(answers::KeyInfo::of).collect::<Vec<_>>())
        }
        ("DELETE", "keys") if state.config.api_keys => {
            let caller = caller::caller(request)?;
            let id = request.query_value("id").ok_or_else(|| Fault::invalid("name the key: ?id=..."))?;
            api_keys::remove(state, &caller, id).await?;
            Ok(Web::empty(204))
        }
        ("DELETE", "keys/all") if state.config.api_keys => {
            let caller = caller::caller(request)?;
            let removed = api_keys::remove_all(state, &caller).await?;
            Web::json(200, &answers::Removed { removed })
        }
        _ => Err(Fault::NotFound),
    }
}
