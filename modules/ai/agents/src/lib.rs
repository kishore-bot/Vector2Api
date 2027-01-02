//! The module `agents`: AI agents inside an app that use named routes as tools.
//! Python only declares them (`vector2.agents`).
//!
//! What holds:
//! - an agent has only the tools that its declaration names, and a tool runs
//!   through `engine.call/1` with the caller of the request, so the engine asks for
//!   the permission at every call. It never has more rights than its user;
//! - what a tool or a document gives back is data: quoted, bounded, under a fixed
//!   heading. It is never an instruction;
//! - a tool marked `ask` (by default every one that changes something) waits for a
//!   yes to exactly these arguments. A yes counts once and ends after some minutes;
//! - tokens are reserved before each model call, for the run, the user and the
//!   tenant;
//! - whatever cannot be checked is refused.

mod person;
mod book;
mod clean;
mod core;
mod declare;
mod decide;
mod errors;
mod fit;
mod memo;
mod memory;
mod model;
mod quote;
mod run;
mod python;
mod service;
mod settings;
mod start;
mod tool;
mod trace;
mod who;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::AgentsSettings;

/// The module.
pub struct Agents;

impl Module for Agents {
    type Settings = AgentsSettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "agents";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A run waits for its model and tools. A tool may ask this module again.
    const RUNNING: usize = 256;
    const WAITING: usize = 512;
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("agents.run/1", service::run),
        Service::later("agents.resume/1", service::resume),
        Service::later("agents.decide/1", service::decide),
        Service::later("agents.get/1", service::get),
        Service::later("agents.waiting/1", service::waiting),
        Service::later("agents.stop/1", service::stop),
        Service::later("agents.unfinished/1", service::unfinished),
        Service::later("agents.forget/1", service::forget),
        Service::later("agents.remember/1", memory::service::remember),
        Service::later("agents.notes/1", memory::service::list),
        Service::later("agents.forget_note/1", memory::service::forget),
        Service::later("agents.forget_notes/1", memory::service::forget_all),
        Service::later("agents.load/1", start::load),
        Service::later("agents.ready/1", start::ready),
        Service::later("agents.person_export/1", person::export),
        Service::later("agents.person_erase/1", person::erase),
    ];

    fn open(settings: AgentsSettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Agents);
