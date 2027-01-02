//! Renewable application leases. All ownership changes use the database clock.

mod line;
mod service;
mod store;

use std::sync::{Arc, Mutex};

use v2_db_use::Store;
use v2_sdk::{Args, Error, Host, Module, Service, Settings, settings};

pub struct Config {
    database: String,
    global: bool,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self { database: String::new(), global: false };
        for (name, value) in settings::pairs("locks", args)? {
            match name.as_str() {
                "database" => config.database = settings::text("locks", &name, value)?,
                "global" => config.global = settings::bool("locks", &name, &value)?,
                "folder" | "flavor" => {}
                _ => return Err(settings::unknown("locks", &name, &["database", "global"])),
            }
        }
        Ok(config)
    }
}

/// The module shares an open store across calls in one worker.
pub struct State {
    store: Store,
    global: bool,
    lines: line::Lines,
    /// Leases that the database may have taken although their caller got an error.
    owed: Mutex<Vec<service::Owed>>,
}

pub struct Locks;

impl Module for Locks {
    type Settings = Config;
    type Instance = Arc<State>;

    const NAME: &'static str = "locks";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    /// Most of them only wait for a lock, for up to a minute, and ask the database
    /// nothing meanwhile. `line::MOST` keeps a part free, so that a renewal and a
    /// release never stand behind them.
    const RUNNING: usize = 4096;
    const SERVICES: &'static [Service<Arc<State>>] = &[
        Service::later("locks.load/1", service::load),
        Service::later("locks.ready/1", service::ready),
        Service::later("locks.acquire/1", service::acquire),
        Service::later("locks.renew/1", service::renew),
        Service::later("locks.release/1", service::release),
        Service::later("locks.settle/1", service::settle),
    ];

    fn open(config: Config, host: &Host) -> Result<Arc<State>, Error> {
        let store = Store::open(host.uses(), 0, &config.database, Self::NAME, &store::tables(), &store::plans())?;
        Ok(Arc::new(State { store, global: config.global, lines: line::Lines::default(), owed: Mutex::default() }))
    }
}

v2_sdk::export_module!(Locks);
