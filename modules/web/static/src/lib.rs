//! The module `static`: the files of a folder, served as they are. No line of
//! Python. The folders come from `[static]` and `[static.NAME]`.
//!
//! What holds:
//! - a file is opened with `openat2` and `RESOLVE_BENEATH`, so no `..` and no
//!   link leads out of its folder, also when it changes while we look;
//! - no name with a dot in front is served, also not through a link;
//! - small files are kept in memory, within a limit of bytes, and read again when
//!   they changed; big files are a flow;
//! - a missing file is the 404 of the app.

mod answer;
mod cache;
mod encoding;
mod name;
mod open;
mod range;
mod service;
mod settings;
mod types;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

pub use settings::Config;

use crate::cache::Cache;

/// The module.
pub struct Static;

/// What one instance keeps.
pub struct State {
    pub(crate) config: Arc<Config>,
    pub(crate) cache: Arc<Cache>,
}

impl Module for Static {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "static";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = 256;
    const SERVICES: &'static [Service<State>] = &[Service::later("static.http/1", service::http)];

    fn check(settings: &Config) -> Result<(), Error> {
        settings.folders_exist()
    }

    fn open(settings: Config, _host: &Host) -> Result<State, Error> {
        open::usable()?;
        settings.folders_exist()?;
        let cache = Arc::new(Cache::new(settings.memory));
        Ok(State { config: Arc::new(settings), cache })
    }
}

v2_sdk::export_module!(Static);
