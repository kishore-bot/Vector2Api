//! The module `files`: sharing over HTTPS (signed links and share links) and
//! WebDAV, on the storage module. FTP is not taken over: it is old and unsafe.
//!
//! What holds:
//! - a link is public: its signature is the permission, for one file and for a
//!   time; WebDAV needs a signed-in user, `[files] read` or `[files] write`;
//! - a small file is answered as bytes, a big one is a flow;
//! - a stored file is sent so that a browser cannot run it as a page of the API;
//! - a tenant keeps at most `[files] quota` bytes through WebDAV.

mod body;
mod caller;
mod dav;
mod headers;
mod link;
mod ready;
mod settings;
mod slots;
mod store;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Args, Ask, Error, Host, Module, Reply, Service, Val};

pub use settings::Config;

use crate::dav::Dav;
use crate::store::Storage;

/// The module.
pub struct FileSharing;

/// What one instance keeps.
pub struct State {
    pub(crate) config: Config,
    pub(crate) store: Storage,
    pub(crate) dav: Dav,
    pub(crate) about: Ask,
    pub(crate) body: Ask,
}

impl Module for FileSharing {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "files";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A PUT keeps its call while the client sends.
    const RUNNING: usize = 512;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("files.link/1", link::http),
        Service::later("files.dav/1", dav::http),
        Service::later("files.ready/1", ready::ready),
        Service::now("files.quota/1", quota),
    ];

    fn open(config: Config, host: &Host) -> Result<Arc<State>, Error> {
        let store = Storage::open(host.uses(), config.storage.clone())?;
        let dav = Dav::new();
        let about = host.uses().ask(12)?;
        let body = host.uses().ask(13)?;
        Ok(Arc::new(State { config, store, dav, about, body }))
    }
}

/// `files.quota/1`: the bytes a tenant may keep, for modules that store files,
/// such as `uploads`.
fn quota(state: &Arc<State>, _: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::Int(i64::try_from(state.config.quota).unwrap_or(i64::MAX))))
}

v2_sdk::export_module!(FileSharing);
