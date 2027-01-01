//! The module `uploads`: large files in parts that go on after a cut, by the tus
//! 1.0 protocol. Python only declares the class a handler takes (`vector2.uploads`).
//!
//! What holds:
//! - every request needs a signed-in user with the permission of the settings, and
//!   sees only the uploads of that user in that tenant;
//! - each part is stored as its own file through the storage module, so nothing is
//!   kept in memory between requests, and any worker takes the next part;
//! - the parts become one file when a handler takes the upload;
//! - size, the number of open uploads and the age are limited.

mod body;
mod caller;
mod date;
mod flying;
mod layout;
mod person;
mod service;
mod settings;
mod slots;
mod store;
mod sweep;
mod tus;
mod writers;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use std::time::Duration;

use v2_sdk::{Ask, AsyncHost, Error, Host, Level, Module, Reply, Service, Work};

pub use settings::Config;

/// Time between two removals of old uploads.
const EVERY: Duration = Duration::from_secs(3600);
/// Uploads that one user sends at the same moment.
const SENDING: usize = 4;

use crate::store::Storage;

/// The module.
pub struct Uploads;

/// What one instance keeps.
pub struct State {
    pub(crate) config: Config,
    pub(crate) store: Storage,
    pub(crate) host: Host,
    pub(crate) body: Ask,
    /// Bodies that one user sends now.
    pub(crate) sending: slots::Slots,
}

impl Module for Uploads {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "uploads";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // An upload keeps its call while the client sends.
    const RUNNING: usize = 512;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("uploads.http/1", service::http),
        Service::later("uploads.finished/1", service::finished),
        Service::later("uploads.person_export/1", person::export),
        Service::later("uploads.person_erase/1", person::erase),
    ];

    fn open(config: Config, host: &Host) -> Result<Arc<State>, Error> {
        let store = Storage::open(host.uses(), config.storage.clone())?;
        let body = host.uses().ask(10)?;
        let sending = slots::Slots::new(SENDING);
        Ok(Arc::new(State { config, store, host: *host, body, sending }))
    }

    fn start(instance: Arc<Arc<State>>, host: AsyncHost) -> Option<Work> {
        let state = Arc::clone(&instance);
        Some(Box::pin(async move {
            let stopping = host.stopping();
            tokio::pin!(stopping);
            // Soon after the start, then every hour.
            let mut wait = Duration::from_secs(60);
            loop {
                tokio::select! {
                    () = &mut stopping => return Ok(Reply::Nothing),
                    () = tokio::time::sleep(wait) => {}
                }
                wait = EVERY;
                if let Err(error) = sweep::run(&state.store, date::now()).await {
                    state.host.log(Level::Warn, &format!("uploads: old uploads were not removed ({})", error.code()));
                }
            }
        }))
    }
}

v2_sdk::export_module!(Uploads);
