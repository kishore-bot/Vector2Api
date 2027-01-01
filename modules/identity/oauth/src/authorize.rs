//! `GET /oauth/authorize` and the answer of the person, `POST /oauth/consent`.
//!
//! Until the client and the address are known to belong together, every fault is a page
//! for the person: nothing is ever sent to an address that was not written in the
//! settings (RFC 6749, section 4.1.2.1).

use v2_sdk::Error;

use crate::ask::Server;
use crate::pages::{self, Question};
use crate::rules::{challenge, hash, name, scope_of, token};
use crate::settings::{Client, OPENID};
use crate::state::State;
use crate::store::{ASK, CODE, Code};
use crate::web::{Params, Person, Request, Web, encoded};

/// Seconds that a question waits for the person, and a code for its client.
const QUESTION: i64 = 600;
const CODE_LIFE: i64 = 60;
/// `prompt=login`: a login of the last minute counts.
const NOW: i64 = 60;

/// A fault that may go back to the client: the word of the RFC, and what is wrong.
type Back = (&'static str, &'static str);

fn stop(text: &str) -> Web {
    Web::page(400, pages::say("This link does not work", text))
}

/// The way back to the client with an answer. `iss` says who answers, so that a client of
/// several servers does not take it for another one's (RFC 9207).
fn back(server: &Server, redirect: &str, state: Option<&str>, parts: &[(&str, &str)]) -> Web {
    let mut url = redirect.to_owned();
    let mut sign = if url.contains('?') { '&' } else { '?' };
    let more = state.map(|state| ("state", state)).into_iter().chain([("iss", server.issuer.as_str())]);
    for (name, value) in parts.iter().copied().chain(more) {
        url.push(sign);
        url.push_str(&format!("{name}={}", encoded(value)));
        sign = '&';
    }
    Web::go(url)
}

/// What a good request asks for.
struct Wish {
    scope: Vec<String>,
    challenge: String,
    nonce: Option<String>,
    jkt: Option<String>,
    /// No page may be shown.
    silent: bool,
    /// The login may be at most so many seconds old.
    max_age: Option<i64>,
}

fn one<'a>(params: &'a Params, name: &str, most: usize) -> Result<Option<&'a str>, Back> {
    match params.one(name) {
        Ok(Some(value)) if value.len() > most => Err(("invalid_request", "a parameter is too long")),
        Ok(value) => Ok(value),
        Err(_) => Err(("invalid_request", "a parameter stands there twice")),
    }
}

fn wish(client: &Client, server: &Server, params: &Params) -> Result<Wish, Back> {
    // Only `resource` may come more than once (RFC 8707).
    if params.doubled("resource") {
        return Err(("invalid_request", "a parameter stands there twice"));
    }
    if one(params, "response_type", 64)? != Some("code") {
        return Err(("unsupported_response_type", "only response_type=code"));
    }
    for (name, error) in [("request", "request_not_supported"), ("request_uri", "request_uri_not_supported")] {
        if params.all(name).next().is_some() {
            return Err((error, "send the parameters in the query"));
        }
    }
    if one(params, "response_mode", 64)?.is_some_and(|mode| mode != "query") {
        return Err(("invalid_request", "only response_mode=query"));
    }
    let asked = one(params, "code_challenge", 128)?.filter(|text| challenge(text));
    let Some(proof) = asked.filter(|_| one(params, "code_challenge_method", 16) == Ok(Some("S256"))) else {
        return Err(("invalid_request", "send code_challenge with code_challenge_method=S256 (PKCE)"));
    };
    let Some(scope) = scope_of(client, one(params, "scope", 4096)?) else {
        return Err(("invalid_scope", "this client may not ask for that"));
    };
    if !params.all("resource").all(|resource| ours(server, resource)) {
        return Err(("invalid_target", "tokens of this server are for this server only"));
    }
    let prompt = one(params, "prompt", 64)?.unwrap_or_default();
    let max_age = match one(params, "max_age", 16)? {
        Some(text) => Some(text.parse::<u32>().map_err(|_| ("invalid_request", "max_age is a number of seconds"))?),
        None => None,
    };
    let fresh = prompt.split(' ').any(|word| word == "login").then_some(NOW);
    let jkt = one(params, "dpop_jkt", 64)?.filter(|_| server.dpop).map(str::to_owned);
    Ok(Wish {
        scope,
        challenge: proof.to_owned(),
        nonce: one(params, "nonce", 512)?.map(str::to_owned),
        jkt,
        silent: prompt == "none",
        max_age: fresh.or(max_age.map(i64::from)),
    })
}

/// Whether an address names this server.
pub(crate) fn ours(server: &Server, resource: &str) -> bool {
    let rest = resource.strip_prefix(server.issuer.trim_end_matches('/'));
    rest.is_some_and(|rest| (rest.is_empty() || rest.starts_with('/')) && !rest.contains('#'))
}

/// To the login page of the app, and then here again.
pub(crate) fn sign_in(state: &State, path: &str, again: bool) -> Web {
    let page = &state.config.login_page;
    let sign = if page.contains('?') { '&' } else { '?' };
    let more = if again { "&prompt=login" } else { "" };
    Web::go(format!("{page}{sign}return_to={}{more}", encoded(path)))
}

/// The person of a request that may allow something.
pub(crate) fn person(request: &Request) -> Result<Option<&Person>, Web> {
    match &request.person {
        Some(person) if person.limited => {
            Err(Web::page(403, pages::say("You are not signed in yourself", "A program or an API key cannot allow another program.")))
        }
        person => Ok(person.as_ref()),
    }
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

pub(crate) async fn authorize(state: &State, request: &Request) -> Result<Web, Error> {
    let server = state.server()?;
    let Some(params) = Params::read(&request.query) else {
        return Ok(stop("It is not written as it should be. Go back to the program and try again."));
    };
    let client = params.one("client_id").ok().flatten().and_then(|name| state.client(name)).filter(|one| one.tenant.is_none());
    let Some(client) = client else {
        return Ok(stop("The program that sent you here is not known."));
    };
    let redirect = params.one("redirect_uri").ok().flatten();
    let Some(redirect) = redirect.filter(|asked| client.redirect.iter().any(|known| known.takes(asked))) else {
        return Ok(stop("The program that sent you here wants the answer at an address that is not its own."));
    };
    // From here on faults go to the client.
    let echo = params.one("state").ok().flatten();
    if echo.is_some_and(|text| text.len() > 1024) {
        return Ok(back(server, redirect, None, &[("error", "invalid_request"), ("error_description", "state is too long")]));
    }
    let refuse = |(error, text): Back| back(server, redirect, echo, &[("error", error), ("error_description", text)]);
    let wish = match wish(client, server, &params) {
        Ok(wish) => wish,
        Err(why) => return Ok(refuse(why)),
    };
    let here = format!("/oauth/authorize?{}", request.query);
    let person = match person(request) {
        Ok(Some(person)) => person,
        Ok(None) if wish.silent => return Ok(refuse(("login_required", "nobody is signed in"))),
        Ok(None) => return Ok(sign_in(state, &here, false)),
        Err(page) => return Ok(page),
    };
    let now = state.now();
    if wish.max_age.is_some_and(|most| now - person.signed_in > most) {
        return Ok(match wish.silent {
            true => refuse(("login_required", "the login is too old")),
            false => sign_in(state, &here, true),
        });
    }
    if wish.silent {
        return Ok(refuse(("consent_required", "the person is asked each time")));
    }
    let Some(epoch) = state.login.epoch(&person.tenant, &person.user).await? else {
        return Ok(sign_in(state, &here, false));
    };
    let secret = token::<32>()?;
    state
        .store
        .add_code(&Code {
            id: hash(&secret),
            kind: ASK.into(),
            client: client.name.clone(),
            user: person.user.clone(),
            tenant: person.tenant.clone(),
            epoch,
            scope: wish.scope.join(" "),
            redirect: redirect.to_owned(),
            state: echo.map(str::to_owned),
            challenge: wish.challenge,
            nonce: wish.nonce,
            jkt: wish.jkt,
            signed_in: person.signed_in,
            expires: now + QUESTION,
            ..Code::default()
        })
        .await?;
    let question = Question { client: &client.name, host: Some(host_of(redirect)), scope: &wish.scope, token: &secret };
    Ok(Web::page(200, pages::ask(&question)))
}

/// The person answered. The question works once, and only for the person that got it: that
/// is what stops another website from answering (a secret in the page, not in a cookie).
pub(crate) async fn consent(state: &State, request: &Request) -> Result<Web, Error> {
    let server = state.server()?;
    let old = || stop("This question was answered or is too old. Go back to the program and start again.");
    let Some(form) = request.form() else { return Ok(old()) };
    let person = match person(request) {
        Ok(Some(person)) => person,
        Ok(None) => return Ok(old()),
        Err(page) => return Ok(page),
    };
    let (Ok(Some(secret)), Ok(Some(answer))) = (form.one("request"), form.one("answer")) else { return Ok(old()) };
    let now = state.now();
    let Some(asked) = state.store.take(&hash(secret), ASK, &person.user, 0, now).await? else { return Ok(old()) };
    // An id is unique over all tenants, but a question is never answered across two.
    if asked.tenant != person.tenant {
        return Ok(old());
    }
    let allowed = answer == "allow";
    let epoch = state.login.epoch(&asked.tenant, &asked.user).await?;
    let same = epoch == Some(asked.epoch);
    if !asked.about.is_empty() {
        return device(state, &asked, allowed && same, now).await;
    }
    let echo = asked.state.as_deref();
    if !allowed || !same {
        let parts = [("error", "access_denied"), ("error_description", "the person did not allow it")];
        return Ok(back(server, &asked.redirect, echo, &parts));
    }
    let code = token::<32>()?;
    let made = Code { id: hash(&code), kind: CODE.into(), state: None, about: name()?, expires: now + CODE_LIFE, ..asked.clone() };
    state.store.add_code(&made).await?;
    Ok(back(server, &asked.redirect, echo, &[("code", code.as_str())]))
}

async fn device(state: &State, asked: &Code, allowed: bool, now: i64) -> Result<Web, Error> {
    let step = if allowed { 1 } else { 2 };
    let done = state.store.decide(&asked.about, &asked.user, step, asked.epoch, asked.signed_in, now).await?;
    Ok(match (done, allowed) {
        (true, true) => Web::page(200, pages::say("Done", "Go back to your device. You can close this page.")),
        (true, false) => Web::page(200, pages::say("Refused", "The device does not get into your account. You can close this page.")),
        (false, _) => stop("The code of the device is too old. Start again on the device."),
    })
}

/// Whether an ID token is asked for.
pub(crate) fn openid(scope: &str) -> bool {
    scope.split(' ').any(|name| name == OPENID)
}
