//! The Rust part of the module `langchain`: which routes of the app are tools for
//! the caller, and one call of such a tool.
//!
//! A tool runs through `engine.call/1` with the handle of the caller, so the
//! permission, the tenant, the rate and the types are checked at every call. The
//! app names the tools; a route that changes something is only taken from the
//! list of writes. No argument or answer is written to a log.

mod service;
mod tools;
#[cfg(test)]
mod tests;

use v2_sdk::{Ask, Error, Host, Module, NoSettings, Service};

const ROUTES: usize = 0;
const CALL: usize = 1;

/// The module. It has no settings.
pub struct LangChain;

pub struct State {
    pub(crate) routes: Ask,
    pub(crate) call: Ask,
}

impl Module for LangChain {
    type Settings = NoSettings;
    type Instance = State;

    const NAME: &'static str = "langchain";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A tool call waits for its route.
    const RUNNING: usize = 256;
    const SERVICES: &'static [Service<State>] = &[
        Service::later("langchain.tools/1", service::list),
        Service::later("langchain.call/1", service::call),
    ];

    fn open(_settings: NoSettings, host: &Host) -> Result<State, Error> {
        let uses = host.uses();
        Ok(State { routes: uses.ask(ROUTES)?, call: uses.ask(CALL)? })
    }
}

v2_sdk::export_module!(LangChain);
