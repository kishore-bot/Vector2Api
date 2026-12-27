//! The module `mcp_client`: tools of other MCP servers (revision 2026-07-28,
//! Streamable HTTP) for the module `agents`.
//!
//! What holds:
//! - only the tools that `[mcp_client.NAME]` names, and only while their
//!   description has the digest that a person agreed to;
//! - a tool in `writes` counts as a command, so `agents` asks for a yes. A tool
//!   that its server says changes something is used from `writes` only;
//! - the caller needs the permission of the server, and its tenant where one is set;
//! - HTTPS through the client module, to public addresses unless `private = true`;
//! - every request has a time limit and every answer a size limit;
//! - an answer is data. No token, argument or answer is written to a log.

mod command;
mod listing;
mod protocol;
mod remote;
mod service;
mod settings;
#[cfg(test)]
mod tests;

use v2_sdk::{Error, Host, Module, Service};

pub use service::State;
pub use settings::Config;

/// The module. Its settings are the sections `[mcp_client.NAME]`.
pub struct McpClient;

impl Module for McpClient {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "mcp_client";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = 128;
    const WAITING: usize = 256;
    const SERVICES: &'static [Service<State>] = &[
        Service::now("mcp_client.allowed/1", service::allowed),
        Service::later("mcp_client.describe/1", service::describe),
        Service::later("mcp_client.call/1", service::call),
        Service::later("mcp_client.command/1", command::run),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        State::new(settings, host)
    }
}

v2_sdk::export_module!(McpClient);
