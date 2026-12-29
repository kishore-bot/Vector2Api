//! The instance of the module.

use std::sync::{Arc, OnceLock};

use tokio::sync::OnceCell;
use v2_db_use::Store;
use v2_sdk::{Ask, Error, Host, Level};

use crate::errors::invalid;
use crate::holders::{self, Holders, Modules};
use crate::settings::UserdataSettings;
use crate::store;

/// The places in `uses` of module.toml.
const JOBS: usize = 4;
const WORKS: usize = 9;
const WORK: usize = 10;

/// The services of the module `jobs`.
#[derive(Clone, Copy)]
pub(crate) struct Jobs {
    pub(crate) open: Ask,
    pub(crate) put: Ask,
    pub(crate) take: Ask,
    pub(crate) renew: Ask,
    pub(crate) finish: Ask,
}

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: UserdataSettings,
    pub(crate) jobs: Jobs,
    pub(crate) modules: Modules,
    pub(crate) works: Option<Ask>,
    pub(crate) work: Option<Ask>,
    /// Set by `ready`, once the marked methods are read.
    holders: OnceLock<Holders>,
    /// The database entries with models of the app, as the app says at its start.
    pub(crate) databases: OnceLock<Vec<String>>,
    /// The runner of erases was started.
    pub(crate) started: OnceCell<()>,
    pub(crate) host: Host,
}

pub(crate) type Shared = Arc<Core>;

impl Core {
    pub(crate) fn open(settings: UserdataSettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let store = Store::open(uses, 0, &settings.database, "userdata", &store::tables(), &store::functions())?;
        let jobs = Jobs {
            open: uses.ask(JOBS)?,
            put: uses.ask(JOBS + 1)?,
            take: uses.ask(JOBS + 2)?,
            renew: uses.ask(JOBS + 3)?,
            finish: uses.ask(JOBS + 4)?,
        };
        Ok(Self {
            store,
            jobs,
            modules: holders::modules(uses)?,
            works: uses.maybe_ask(WORKS)?,
            work: uses.maybe_ask(WORK)?,
            holders: OnceLock::new(),
            databases: OnceLock::new(),
            started: OnceCell::new(),
            settings,
            host: *host,
        })
    }

    pub(crate) fn set_holders(&self, holders: Holders) {
        let _ = self.holders.set(holders);
    }

    pub(crate) fn holders(&self) -> Result<&Holders, Error> {
        self.holders.get().ok_or_else(|| invalid("userdata has not started yet. Use it after the start"))
    }

    /// Never given a value of a person.
    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}
