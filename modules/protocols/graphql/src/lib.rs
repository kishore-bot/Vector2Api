//! The module `graphql`: the routes of the app over GraphQL (`POST /graphql`, and
//! `GET` for reads). Each field of `Query` and `Mutation` is one route.
//!
//! ```toml
//! [graphql]
//! path = "/graphql"
//! ```
//!
//! A field passes `engine.call/1` with the handle of the caller, so permission,
//! tenant, rate, type and payment checks are those of a normal request. Every
//! limit of a document is checked before the first route runs.

mod command;
mod known;
mod lang;
mod plan;
mod run;
mod schema;
mod sdl;
mod settings;
mod state;
#[cfg(test)]
mod tests;

use v2_sdk::{Error, Host, Module, Service};

pub use settings::Config;
pub use state::State;

/// The module. Its settings are the section `[graphql]`.
pub struct Graphql;

impl Module for Graphql {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "graphql";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A call waits for its routes. Refusals must not wait behind them.
    const RUNNING: usize = 512;
    const WAITING: usize = 512;
    const SERVICES: &'static [Service<State>] = &[
        Service::later("graphql.http/1", run::http),
        Service::now("graphql.paths/1", state::paths),
        Service::later("graphql.prepare/1", state::prepare),
        Service::later("graphql.command/1", command::run),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        State::new(settings, host)
    }
}

v2_sdk::export_module!(Graphql);
