//! The module `oauth`: the app is the login server of other programs.
//!
//! ```toml
//! [oauth]
//! login_page = "/login"                        # where people sign in
//! device = true                                # sign in on a device with a short code
//!
//! [oauth.clients.phone]                        # an app with people
//! redirect = ["https://shop.example/callback"]
//! permissions = ["orders:read"]
//!
//! [oauth.clients.nightly]                      # a program without a person
//! secret = true                                # vector2 secrets set oauth.nightly.secret
//! tenant = "acme"
//! permissions = ["orders:read"]
//! ```
//!
//! `login` has the accounts and signs every token; here are the clients, what each person
//! allowed them, and the pages. Of OAuth 2.0 (RFC 6749) with the rules of RFC 9700 and the
//! draft of OAuth 2.1: the code flow with PKCE for every client, client credentials, and
//! the device flow (RFC 8628) when it is switched on. Never the implicit and the password
//! flow. With the scope `openid` also an ID token (OpenID Connect).

mod ask;
mod authorize;
mod device;
mod pages;
mod rules;
mod settings;
mod state;
mod store;
mod tables;
#[cfg(test)]
mod tests;
mod token;
mod web;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::json;
use v2_sdk::{Call, Error, Host, Level, Module, Reply, Service, Work};
use v2_userdata_contract::{Removed, erase_reply, export, export_reply, read_args};

pub use settings::Config;
pub use state::State;

use crate::settings::OPENID;
use crate::state::Fault;
use crate::store::{SOURCES, Store};
use crate::web::{Refusal, Request, Web};

/// The place of `db.load/1` in `uses` of module.toml.
const DATABASE: usize = 5;
const CLEAN_EVERY: Duration = Duration::from_secs(60);

/// The module. Its settings are the section `[oauth]`.
pub struct OAuth;

impl Module for OAuth {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "oauth";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("oauth.http/1", http),
        Service::later("oauth.load/1", load),
        Service::later("oauth.ready/1", ready),
        Service::later("oauth.person_export/1", person_export),
        Service::later("oauth.person_erase/1", person_erase),
    ];

    fn open(config: Config, host: &Host) -> Result<Arc<State>, Error> {
        let uses = host.uses();
        let store = Store::open(uses, DATABASE, &config.database)?;
        let login = ask::Login::new(uses)?;
        let writer = *host;
        let log: state::Log = Arc::new(move |level, line: &str| writer.log(level, line));
        Ok(Arc::new(State { config, store, login, server: OnceLock::new(), log }))
    }
}

v2_sdk::export_module!(OAuth);

/// What the description of the server says besides (RFC 8414, OpenID Connect Discovery).
/// `login` puts its address before each `_endpoint`.
fn metadata(config: &Config) -> String {
    let (mut grants, mut scopes) = (Vec::new(), vec![OPENID.to_owned()]);
    let any = |which: fn(&settings::Client) -> bool| config.clients.values().any(which);
    if any(|client| !client.redirect.is_empty()) {
        grants.push("authorization_code");
    }
    if config.people() {
        grants.push("refresh_token");
    }
    if any(|client| client.tenant.is_some()) {
        grants.push("client_credentials");
    }
    if config.device {
        grants.push("urn:ietf:params:oauth:grant-type:device_code");
    }
    for client in config.clients.values() {
        scopes.extend(client.permissions.iter().cloned());
    }
    scopes.sort();
    scopes.dedup();
    let mut said = json!({
        "authorization_endpoint": "/oauth/authorize",
        "token_endpoint": "/oauth/token",
        "revocation_endpoint": "/oauth/revoke",
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": grants,
        "scopes_supported": scopes,
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "revocation_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "authorization_response_iss_parameter_supported": true,
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "claims_supported": ["iss", "sub", "aud", "iat", "exp", "auth_time", "nonce", "tenant", "preferred_username"],
        "prompt_values_supported": ["none", "login", "consent"],
    });
    if config.device {
        said["device_authorization_endpoint"] = "/oauth/device_authorization".into();
    }
    said.to_string()
}

/// `oauth.load/1`: the tables reach the database module, and `login` learns of the clients.
fn load(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        state.store.0.load().await?;
        let programs = state.config.clients.values().filter_map(|client| {
            let tenant = client.tenant.as_deref()?;
            Some((client.name.as_str(), tenant, client.permissions.as_slice()))
        });
        let (server, cookies) = state.login.tell(metadata(&state.config), programs).await?;
        let wrong = |text: &str| Error::refused("E_VALIDATION", text);
        let server = server.filter(|server| server.issuer.starts_with("https://")).ok_or_else(|| {
            wrong("[oauth] needs the public address of this app: [login] issuer = \"https://login.example.com\", without publish = false")
        })?;
        if state.config.people() && !cookies {
            return Err(wrong("[oauth] has clients with people, and they sign in with a browser: set [login] cookie = true"));
        }
        // An ID token is for the client, an access token for `name`. With one name for both an
        // app that trusts `name` would take "who signed in" for "may use this", without a cap.
        if state.client(&server.name).is_some() {
            return Err(wrong(&format!(
                "[oauth.clients.{0}] has the name of [login] name = \"{0}\", which says whom the access tokens are for. Give the client another name",
                server.name
            )));
        }
        // A test may start the same instance again.
        let _ = state.server.set(server);
        Ok(Reply::Nothing)
    })
}

/// `oauth.ready/1`: before the port is open.
fn ready(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = Arc::clone(call.instance());
        state.store.grant("").await.map_err(|error| {
            Error::failed("not_ready", format!("oauth: the tables cannot be read: {}. Run `vector2 migrate` to make them", error.message()))
        })?;
        call.background(async move {
            loop {
                tokio::time::sleep(CLEAN_EVERY).await;
                if state.store.clean(state.now()).await.is_err() {
                    (state.log)(Level::Warn, "oauth: old codes and grants were not removed");
                }
            }
        })?;
        Ok(Reply::Nothing)
    })
}

/// Whether a fault of the database or of `login` passes by itself.
fn busy(error: &Error) -> bool {
    v2_db_use::reason(error) == v2_db_use::Reason::Busy || error.code() == "E_UNAVAILABLE"
}

fn http(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let request = Request::read(call.args()?)?;
        let person = matches!(request.path.as_str(), "/oauth/authorize" | "/oauth/consent" | "/oauth/device");
        let done = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/oauth/authorize") => authorize::authorize(state, &request).await.map_err(Fault::Ours),
            ("POST", "/oauth/consent") => authorize::consent(state, &request).await.map_err(Fault::Ours),
            ("POST", "/oauth/token") => token::token(state, &request).await,
            ("POST", "/oauth/revoke") => token::revoke(state, &request).await,
            ("POST", "/oauth/device_authorization") if state.config.device => device::start(state, &request).await,
            ("GET", "/oauth/device") if state.config.device => Ok(device::page(state, &request)),
            ("POST", "/oauth/device") if state.config.device => device::typed_in(state, &request).await.map_err(Fault::Ours),
            _ => Ok(Web::empty(404)),
        };
        let web = match done {
            Ok(web) => web,
            Err(Fault::Told(refusal)) => refusal.into_web(),
            Err(Fault::Ours(error)) => {
                let passes = busy(&error);
                if !passes {
                    (state.log)(Level::Error, &format!("oauth: {}: {}", error.code(), error.message()));
                }
                match (person, passes) {
                    (true, true) => Web::page(503, pages::say("Try again in a moment", "The server is busy.")),
                    (true, false) => Web::page(500, pages::say("This did not work", "The fault is on our side. Try again later.")),
                    (false, true) => Refusal("temporarily_unavailable", "the server is busy. Try again").into_web(),
                    (false, false) => Web::json(500, &json!({ "error": "server_error", "error_description": "the fault is on the server" })),
                }
            }
        };
        Ok(web.into_reply())
    })
}

fn person_export(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let ask = read_args(&call.args()?)?;
        let (parts, next) = export(&call.instance().store.0, SOURCES, &ask).await?;
        Ok(export_reply(parts, next))
    })
}

fn person_erase(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let ask = read_args(&call.args()?)?;
        let count = call.instance().store.erase(&ask.tenant, &ask.user).await?;
        Ok(erase_reply(vec![Removed { table: SOURCES[0].table.into(), count }], None))
    })
}
