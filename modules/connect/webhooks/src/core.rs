//! The instance of the module.

use std::sync::Arc;

use tokio::sync::OnceCell;
use v2_db_use::{Answer, Fun, Param, Store};
use v2_sdk::{Ask, Error, Host, Level, Reply, Val};

use crate::deliver::Running;
use crate::errors::{invalid, odd};
use crate::net::Https;
use crate::seal::Sealer;
use crate::settings::HookSettings;
use crate::store::{self, tables};

/// The places in `uses` of module.toml.
const JOBS: usize = 4;

/// The services of the module `jobs`.
#[derive(Clone, Copy)]
pub(crate) struct Jobs {
    pub(crate) open: Ask,
    pub(crate) put: Ask,
    pub(crate) take: Ask,
    pub(crate) finish: Ask,
    pub(crate) add: Ask,
    pub(crate) check: Ask,
}

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: HookSettings,
    pub(crate) sealer: Sealer,
    pub(crate) net: Https,
    pub(crate) jobs: Jobs,
    pub(crate) running: Running,
    host: Host,
    /// The runner of deliveries was started.
    pub(crate) started: OnceCell<()>,
}

/// The instance as the services share it.
pub(crate) type Shared = Arc<Core>;

impl Core {
    pub(crate) fn open(settings: HookSettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        // No key, no start: a secret is never stored as it is.
        let sealer = Sealer::new(&settings.data, &settings.previous_data)?;
        let net = Https::new(settings.timeout, settings.workers)?;
        let store =
            Store::open(uses, 0, &settings.database, "webhooks", &tables::tables(), &store::functions())?;
        let jobs = Jobs {
            open: uses.ask(JOBS)?,
            put: uses.ask(JOBS + 1)?,
            take: uses.ask(JOBS + 2)?,
            finish: uses.ask(JOBS + 3)?,
            add: uses.ask(JOBS + 4)?,
            check: uses.ask(JOBS + 5)?,
        };
        Ok(Self {
            store,
            sealer,
            net,
            jobs,
            running: Running::default(),
            settings,
            host: *host,
            started: OnceCell::new(),
        })
    }

    /// A function over a table without the tenant filter of the database module.
    pub(crate) async fn run(&self, fun: Fun, transaction: Option<i64>, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, transaction, None, args).await
    }

    /// The jobs and the events must be in one database, or "both or neither" is false.
    pub(crate) async fn same_database(&self) -> Result<(), Error> {
        let Reply::Value(Val::Text(entry)) = self.jobs.open.ask(Val::list([])).await? else {
            return Err(odd("jobs.open/1"));
        };
        if entry == self.settings.database {
            Ok(())
        } else {
            Err(invalid("set [webhooks] database and [jobs] database to the same entry"))
        }
    }

    /// Never given a secret, an address or a body.
    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}
