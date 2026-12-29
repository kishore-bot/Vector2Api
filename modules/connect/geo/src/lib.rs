//! The module `geo`: PostGIS shapes on the app's own tables, and OGC API
//! Features (read). Python only declares it (`vector2.geo`).
//!
//! What holds:
//! - every statement that reads or writes rows holds the tenant of the verified
//!   caller, and leaves out soft-deleted rows. No tenant is refused;
//! - a table with a rule of `only` cannot be a layer: the database module
//!   refuses the statements that name it, and the start stops;
//! - every value is a parameter. The only names in a statement are those of
//!   `[geo.NAME]`, checked at the start;
//! - only PostgreSQL with PostGIS.

mod asker;
mod core;
mod layer;
mod ogc;
mod settings;
mod shape;
mod sql;
mod start;
mod statements;
mod words;

use std::sync::Arc;

use v2_sdk::{Args, Error, Host, Module, Reply, Service, Val};

use crate::core::{Core, Shared};
use crate::settings::Config;

/// The module.
pub struct Geo;

/// `[]` -> the entry of `[db]`, so that Python can join the transaction of a
/// `@command`.
fn entry(core: &Shared, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(Reply::Value(Val::from(core.config.database.as_str())))
}

impl Module for Geo {
    type Settings = Config;
    type Instance = Arc<Core>;

    const NAME: &'static str = "geo";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("geo.put/1", words::put),
        Service::later("geo.get/1", words::get),
        Service::later("geo.near/1", words::near),
        Service::later("geo.match/1", words::matching),
        Service::now("geo.entry/1", entry),
        Service::later("geo.ogc/1", ogc::http),
        Service::later("geo.load/1", start::load),
        Service::later("geo.ready/1", start::ready),
    ];

    fn open(settings: Config, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Geo);
