//! The module `roles`: stored roles, which admins change while the app runs.
//! See `module.toml`.
//!
//! ```toml
//! [roles]
//! database = "accounts"   # the database entry of the tables; without it, [db]
//! ```
//!
//! The roles and permissions of the code (`Access(roles=[...])`) stay in the code
//! and are checked by the engine. This module stores more roles, per tenant, and
//! who has which role, and gives the engine the whole table (`engine.access/1`).
//! When `login` deletes or switches off an account, its memberships go with it
//! (`roles.forget/1`), in the same transaction on the same database entry.
//! Without a fresh table the engine refuses everybody: see `refresh`.

mod admin;
mod code;
mod engine;
mod fault;
mod leave;
mod refresh;
mod rights;
mod services;
mod settings;
mod store;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use v2_sdk::{Error, Host, Level, Module, Service};

pub use settings::Config;
pub use services::State;

/// The places in `uses` of module.toml.
const ENGINE: usize = 0;
const DATABASE: usize = 1;

/// The module. Its settings are the section `[roles]`.
pub struct Stored;

impl Module for Stored {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "roles";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = 256;
    const WAITING: usize = 1024;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("roles.load/1", services::load),
        Service::later("roles.ready/1", services::ready),
        Service::later("roles.fresh/1", services::fresh),
        Service::now("roles.authzen_paths/1", services::authzen::paths),
        Service::later("roles.authzen/1", services::authzen::evaluate),
        Service::later("roles.add_role/1", services::add_role),
        Service::later("roles.change_role/1", services::change_role),
        Service::later("roles.remove_role/1", services::remove_role),
        Service::later("roles.give/1", services::give),
        Service::later("roles.take/1", services::take),
        Service::later("roles.members/1", services::members),
        Service::later("roles.roles/1", services::roles),
        Service::later("roles.roles_of/1", services::roles_of),
        Service::later("roles.ends/1", services::ends),
        Service::later("roles.first_admin/1", services::first_admin),
        Service::later("roles.forget/1", services::forget),
        Service::later("roles.forget_user/1", services::forget_user),
        Service::later("roles.person_export/1", services::person_export),
        Service::later("roles.person_erase/1", services::person_erase),
    ];

    fn open(settings: Config, host: &Host) -> Result<Arc<State>, Error> {
        let uses = host.uses();
        let engine = uses.maybe_ask(ENGINE)?.map(engine::Engine::new);
        // Without a database module there are no stored roles; `roles.load/1` says so.
        let store = match uses.maybe_ask(DATABASE)? {
            Some(_) => Some(store::db::DbStore::open(uses, DATABASE, &settings.database)?),
            None => None,
        };
        let writer = *host;
        let log: refresh::Log = Arc::new(move |line: &str| writer.log(Level::Error, line));
        Ok(Arc::new(State::new(engine, store, settings.database, settings.authzen_resource, log)))
    }
}

v2_sdk::export_module!(Stored);
