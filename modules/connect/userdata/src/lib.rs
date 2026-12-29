//! The module `userdata`: show and erase the data of one person. Python only
//! declares it (`vector2.userdata`).
//!
//! What holds:
//! - the tenant is the one of the verified caller, never an argument. A user asks
//!   for their own data; for another user the caller needs the permission of the
//!   settings. Without a caller nothing is done;
//! - an erase runs only for the plan that was confirmed: a digest over tenant,
//!   user, tables and counts;
//! - it runs as a job in blocks. Every block removes what is still there, so a
//!   crash goes on, and a last walk must find nothing;
//! - an export is answered block by block to the one who asked and is stored
//!   nowhere;
//! - the tables of the app's models are walked by the database module, from the
//!   marks on their fields;
//! - the audit row keeps who asked and the counts, never a value of the person;
//! - no rule of `only` counts: this is the app's own work.

mod access;
mod core;
mod database;
mod errors;
mod holders;
mod people;
mod report;
mod runner;
mod service;
mod settings;
mod store;
mod walk;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::UserdataSettings;

/// The module.
pub struct Userdata;

impl Module for Userdata {
    type Settings = UserdataSettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "userdata";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("userdata.export/1", service::export),
        Service::later("userdata.plan/1", service::plan),
        Service::later("userdata.erase/1", service::erase),
        Service::later("userdata.status/1", service::status),
        Service::later("userdata.load/1", service::load),
        Service::later("userdata.ready/1", service::ready),
        Service::now("userdata.databases/1", service::databases),
    ];

    fn open(settings: UserdataSettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Userdata);
