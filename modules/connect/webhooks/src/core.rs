//! The instance of the module.

use std::sync::{Arc, OnceLock};

use tokio::sync::OnceCell;
use v2_db_use::{Answer, Fun, Param, Store};
use v2_sdk::{Ask, Error, Host, Level, Reply, Val};

use crate::deliver::Running;
use crate::errors::{invalid, odd};
use crate::incoming::declare::{self, Declared};
use crate::incoming::plan::Plan;
use crate::net::Https;
use crate::seal::Sealer;
use crate::settings::HookSettings;
use crate::store::{self, tables};

/// The places in `uses` of module.toml.
const JOBS: usize = 4;
const WORKS: usize = 8;
const WORK: usize = 9;

const OLD_ENGINE: &str = "this engine does not run marked methods. Update vector2api";

/// The services of the module `jobs`.
#[derive(Clone, Copy)]
pub(crate) struct Jobs {
    pub(crate) open: Ask,
    pub(crate) put: Ask,
    pub(crate) take: Ask,
    pub(crate) finish: Ask,
}

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: HookSettings,
    pub(crate) sealer: Sealer,
    pub(crate) net: Https,
    pub(crate) jobs: Jobs,
    pub(crate) running: Running,
    works: Option<Ask>,
    work: Option<Ask>,
    /// The `@webhook` methods, once they were read.
    planned: OnceLock<Result<Plan, String>>,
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
        };
        Ok(Self {
            store,
            sealer,
            net,
            jobs,
            running: Running::default(),
            works: uses.maybe_ask(WORKS)?,
            work: uses.maybe_ask(WORK)?,
            planned: OnceLock::new(),
            settings,
            host: *host,
            started: OnceCell::new(),
        })
    }

    /// A function over a table without the tenant filter of the database module.
    pub(crate) async fn run(&self, fun: Fun, transaction: Option<i64>, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, transaction, None, args).await
    }

    /// The methods marked `@webhook`. The outer error: the engine cannot say. The
    /// inner one: a method is declared wrongly.
    pub(crate) async fn declared(&self) -> Result<Result<Vec<Declared>, String>, Error> {
        let works = self.works.ok_or_else(|| Error::refused("unavailable", OLD_ENGINE))?;
        match works.ask(Val::list([Val::from("webhooks")])).await? {
            Reply::Value(value) => Ok(declare::read(value)),
            _ => Err(odd("engine.works/1")),
        }
    }

    pub(crate) fn plan(&self, declared: Result<Vec<Declared>, String>) {
        let made = declared.and_then(|declared| Plan::build(declared, &self.settings));
        let _ = self.planned.set(made);
    }

    /// The plan, if the methods were read. An error says what to change.
    pub(crate) fn planned(&self) -> Result<Option<&Plan>, Error> {
        match self.planned.get() {
            Some(Ok(plan)) => Ok(Some(plan)),
            Some(Err(why)) => Err(Error::refused("E_VALIDATION", why.clone())),
            None => Ok(None),
        }
    }

    /// The webhooks that are served.
    pub(crate) fn hooks(&self) -> Option<&Plan> {
        self.planned.get().and_then(|made| made.as_ref().ok())
    }

    /// The service that runs a marked method.
    pub(crate) fn work(&self) -> Result<Ask, Error> {
        self.work.ok_or_else(|| Error::refused("unavailable", OLD_ENGINE))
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
