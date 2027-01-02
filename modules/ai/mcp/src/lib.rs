//! The module `mcp`: chosen routes of the app as tools for AI agents, over the
//! Model Context Protocol (Streamable HTTP, revisions 2026-07-28, 2025-11-25 and
//! 2025-06-18). Server side only.
//!
//! ```toml
//! [mcp]
//! tools = ["Orders.get", "Orders.recent"]     # routes that only read
//! writes = ["Orders.cancel"]                  # routes that change something
//! ```
//!
//! A tool call goes through `engine.call/1` with the handle of the caller, so
//! permission, tenant, rate and type checks are those of a normal request. No
//! token, argument or answer is ever written to a log.

mod catalogue;
mod http;
mod outcome;
mod protocol;
mod service;
mod settings;
#[cfg(test)]
mod tests;

use v2_sdk::{Error, Host, Module, Service};

pub use service::State;
pub use settings::Config;

/// The module. Its settings are the section `[mcp]`.
pub struct Mcp;

impl Module for Mcp {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "mcp";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A tool call waits for its route. Lists and refusals must not wait behind it.
    const RUNNING: usize = 512;
    const WAITING: usize = 512;
    const SERVICES: &'static [Service<State>] = &[
        Service::later("mcp.http/1", service::http),
        Service::later("mcp.metadata/1", service::metadata),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        State::new(settings, host)
    }
}

v2_sdk::export_module!(Mcp);
