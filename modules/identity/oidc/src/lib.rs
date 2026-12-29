//! The module `oidc`: tokens of an outside OpenID Connect provider.
//!
//! - An API gives `issuer` and `audience`; `identity.verify/1` then accepts the
//!   provider's signed tokens.
//! - A website adds `client_id`, `redirect_uri`, a client secret or key and
//!   `cookie_key`: the authorization code flow with PKCE. The browser only ever
//!   gets `HttpOnly` cookies, never a token of the provider.
//!
//! No token, code, secret or cookie is written to a log.

mod login;
mod settings;
mod state;
#[cfg(test)]
mod tests;
mod verify;

use v2_sdk::{Error, Host, Module, Service};

pub use settings::Config;
pub use state::State;

/// The module. Its settings are the section `[oidc]`.
pub struct Oidc;

impl Module for Oidc {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "oidc";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // Each running callback holds one request to the provider.
    const RUNNING: usize = 128;
    const WAITING: usize = 256;
    const SERVICES: &'static [Service<State>] = &[
        Service::now("identity.verify/1", verify::service),
        Service::now("oidc.login/1", login::start),
        Service::later("oidc.callback/1", login::callback),
        Service::now("oidc.logout/1", login::logout),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        State::open(settings, *host)
    }
}

v2_sdk::export_module!(Oidc);
