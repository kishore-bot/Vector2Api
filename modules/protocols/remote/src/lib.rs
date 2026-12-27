//! The module `remote`: the calls between the services of one app.
//!
//! `remote.start/1` reads the certificates, opens the listener for services and
//! keeps what may be asked. The app then asks `remote.next/1` for the calls of
//! other services, answers them with `remote.done/1`, and sends its own with
//! `remote.call/1`. A peer is believed only after its certificate and the
//! signature of its statement agree.

mod call;
mod compat;
mod identity;
mod listener;
mod pool;
mod settings;
mod state;
mod statement;
#[cfg(test)]
mod tests;

use v2_sdk::{Error, Host, Module, Service};

pub use settings::Config;
pub use state::State;

/// The module. Its settings are the section `[remote]`.
pub struct Remote;

impl Module for Remote {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "remote";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // Each call in flight, in or out, holds one place while it waits.
    const RUNNING: usize = 1024;
    const WAITING: usize = 1024;
    const SERVICES: &'static [Service<State>] = &[
        Service::later("remote.start/1", listener::start),
        Service::later("remote.next/1", listener::next),
        Service::later("remote.done/1", listener::done),
        Service::later("remote.call/1", call::call),
    ];

    fn open(settings: Config, host: &Host) -> Result<State, Error> {
        Ok(State::new(settings, *host))
    }
}

v2_sdk::export_module!(Remote);
