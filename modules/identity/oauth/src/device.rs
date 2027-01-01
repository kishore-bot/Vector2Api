//! Sign in on a device without a browser (RFC 8628): the device shows a code, and the
//! person types it here. Off without `[oauth] device = true`, because the weak point is a
//! person who types the code of somebody else (RFC 10027).

use serde_json::json;
use v2_sdk::Error;

use crate::authorize::{person, sign_in};
use crate::pages::{self, Question};
use crate::rules::{hash, scope_of, token, typed, user_code};
use crate::state::{Fault, State};
use crate::store::{ASK, Code, DEVICE_KIND};
use crate::token::client_of;
use crate::web::{Params, Refusal, Request, Web};

/// Seconds that a device waits, and between two of its questions.
const LIFE: i64 = 600;
/// Devices of one client that wait at the same time. About: a few at once may pass it.
const MOST_WAITING: i64 = 10_000;
pub(crate) const GAP: i64 = 5;

/// `POST /oauth/device_authorization`.
pub(crate) async fn start(state: &State, request: &Request) -> Result<Web, Fault> {
    let server = state.server()?;
    let form = request.form().ok_or(Refusal("invalid_request", "send a form (application/x-www-form-urlencoded)"))?;
    let client = client_of(state, request, &form)?;
    // A client with an address uses it: a code for another device would only help a thief.
    if client.tenant.is_some() || !client.redirect.is_empty() {
        return Err(Refusal("unauthorized_client", "this client does not sign in with a code on another device").into());
    }
    let asked = form.one("scope").map_err(|_| Refusal("invalid_request", "scope stands there twice"))?;
    let scope = scope_of(client, asked).ok_or(Refusal("invalid_scope", "this client may not ask for that"))?;
    let (secret, shown) = (token::<32>()?, user_code()?);
    let now = state.now();
    // Anybody can ask for codes, so the table has an end.
    if state.store.devices(&client.name, now).await? >= MOST_WAITING {
        return Err(Refusal("temporarily_unavailable", "too many devices wait. Try again in some minutes").into());
    }
    let row = Code {
        id: hash(&secret),
        kind: DEVICE_KIND.into(),
        client: client.name.clone(),
        scope: scope.join(" "),
        user_code: shown.clone(),
        gap: GAP,
        expires: now + LIFE,
        ..Code::default()
    };
    state.store.add_code(&row).await?;
    let page = format!("{}/oauth/device", server.issuer.trim_end_matches('/'));
    Ok(Web::json(
        200,
        &json!({
            "device_code": secret,
            "user_code": shown,
            "verification_uri": page,
            "verification_uri_complete": format!("{page}?user_code={shown}"),
            "expires_in": LIFE,
            "interval": GAP,
        }),
    ))
}

/// `GET /oauth/device`: the person types the code, or sees the one from the address.
pub(crate) fn page(state: &State, request: &Request) -> Web {
    let here = match request.query.is_empty() {
        true => "/oauth/device".to_owned(),
        false => format!("/oauth/device?{}", request.query),
    };
    match person(request) {
        Err(page) => page,
        Ok(None) => sign_in(state, &here, false),
        Ok(Some(_)) => {
            let params = Params::read(&request.query);
            let given = params.as_ref().and_then(|params| params.one("user_code").ok().flatten()).and_then(typed);
            Web::page(200, pages::code(given.as_deref().unwrap_or_default(), false))
        }
    }
}

/// `POST /oauth/device`: a good code leads to the question.
pub(crate) async fn typed_in(state: &State, request: &Request) -> Result<Web, Error> {
    let person = match person(request) {
        Ok(Some(person)) => person,
        Ok(None) => return Ok(sign_in(state, "/oauth/device", false)),
        Err(page) => return Ok(page),
    };
    let wrong = || Web::page(400, pages::code("", true));
    let form = request.form();
    let given = form.as_ref().and_then(|form| form.one("user_code").ok().flatten()).and_then(typed);
    let Some(given) = given else { return Ok(wrong()) };
    let now = state.now();
    let Some(device) = state.store.waiting(&given, now).await? else { return Ok(wrong()) };
    if !state.store.claim(&device.id, &person.user, &person.tenant, now).await? {
        return Ok(wrong());
    }
    let Some(epoch) = state.login.epoch(&person.tenant, &person.user).await? else {
        return Ok(sign_in(state, "/oauth/device", false));
    };
    let secret = token::<32>()?;
    let question = Code {
        id: hash(&secret),
        kind: ASK.into(),
        client: device.client.clone(),
        user: person.user.clone(),
        tenant: person.tenant.clone(),
        epoch,
        scope: device.scope.clone(),
        signed_in: person.signed_in,
        about: device.id,
        expires: device.expires,
        ..Code::default()
    };
    state.store.add_code(&question).await?;
    let scope: Vec<String> = device.scope.split(' ').map(str::to_owned).collect();
    Ok(Web::page(200, pages::ask(&Question { client: &device.client, host: None, scope: &scope, token: &secret })))
}
