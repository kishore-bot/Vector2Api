//! The module `a2a`: the Agent2Agent protocol 1.0 (JSON-RPC binding) for named
//! agents and routes of the app.
//!
//! ```toml
//! [a2a]
//! url = "https://api.example.com/a2a"
//! name = "Shop"
//! description = "Answers questions about orders."
//! agents = ["Help.ask"]          # `@agent` methods
//! routes = ["Orders.get"]        # routes that only read
//! writes = ["Orders.cancel"]     # routes that change something
//! ```
//!
//! What holds:
//! - a call runs the route through `engine.call/1` with the handle of the caller;
//! - a task is an agent run: it belongs to its tenant and user, and every other
//!   caller gets the answer of a task that does not exist;
//! - a remote agent is asked at the fixed address of its settings only, and its
//!   answer is data;
//! - a message never approves anything: `agents.decide/1` is not asked;
//! - no token, question or answer is written to a log.

mod card;
mod catalogue;
mod limits;
mod ops;
mod params;
mod remote;
mod serve;
mod settings;
mod state;
mod stream;
mod task;
#[cfg(test)]
mod tests;
mod wire;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

pub use settings::Config;
pub use state::State;

/// The module. Its settings are the section `[a2a]`.
pub struct A2a;

impl Module for A2a {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "a2a";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A call waits for its agent. Refusals and lists must not wait behind it.
    const RUNNING: usize = 256;
    const WAITING: usize = 512;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("a2a.http/1", serve::http),
        Service::now("a2a.card/1", serve::card),
        Service::later("a2a.ready/1", state::ready),
        Service::later("a2a.send/1", remote::send),
    ];

    fn open(settings: Config, host: &Host) -> Result<Arc<State>, Error> {
        State::new(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(A2a);
