//! The module `openapi`: the description of the app (OpenAPI 3.2) made from the
//! same types that check its requests, one docs page without any script from the
//! network, and files for Postman and Bruno.
//!
//! Defaults of parameters are never written: they may be secrets.

mod answers;
mod asyncapi;
mod bruno;
mod collection;
mod command;
mod document;
mod docstring;
mod groups;
mod page;
mod postman;
mod route;
mod schema;
mod security;
mod service;
mod settings;
#[cfg(test)]
mod tests;

use v2_sdk::{Error, Host, Module, Service};

pub use service::State;
pub use settings::Config;

/// The module. Its settings are the section `[openapi]`.
pub struct OpenApi;

impl Module for OpenApi {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "openapi";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<State>] = &[
        Service::later("openapi.json/1", service::json),
        Service::now("openapi.docs/1", service::docs),
        Service::later("openapi.command/1", command::run),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        State::new(settings, host)
    }
}

v2_sdk::export_module!(OpenApi);
