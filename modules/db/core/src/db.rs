//! The database of one module: its driver, its catalog, its plans, and its open
//! transactions. Startup checks and compiles everything; requests only run.

use std::time::Duration;

use crate::check_catalog;
use crate::driver::Driver;
use crate::error::Res;
use crate::model::Catalog;
use crate::plan::Plan;
use crate::ready::{self, Ready};
use crate::retry::Pause;
use crate::tx::Sessions;

/// The limits of one database module. Each one is a number, never unbounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Open transactions at once. A begin above this is refused.
    pub max_open: usize,
    /// A transaction that nobody used for this long is rolled back.
    pub idle: Duration,
    /// The longest one statement may take in the database.
    pub statement: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_open: 64,
            idle: Duration::from_secs(30),
            statement: Duration::from_secs(30),
        }
    }
}

/// Where the database text of a fault goes: the log of the host.
pub type Sink = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub struct Db<D: Driver, P: Pause> {
    pub(crate) driver: D,
    /// The log of the host. None in tests.
    pub(crate) log: Option<Sink>,
    pub(crate) pause: P,
    pub(crate) catalog: Catalog,
    /// Index = the plan number that `db.load/1` gave.
    pub(crate) plans: Vec<Ready<D>>,
    pub(crate) sessions: Sessions<D::Tx>,
    pub(crate) statement: Duration,
}

impl<D: Driver, P: Pause> Db<D, P> {
    /// Checks the catalog, then checks, compiles and prepares every plan. Any
    /// error names the function and the place, and the database does not start.
    pub fn new(driver: D, pause: P, catalog: Catalog, plans: &[Plan], limits: Limits) -> Res<Self> {
        check_catalog::check(&catalog)?;
        let mut compiled = Vec::with_capacity(plans.len());
        for plan in plans {
            compiled.push(ready::build(&driver, &catalog, plan)?);
        }
        Ok(Self {
            driver,
            log: None,
            pause,
            catalog,
            plans: compiled,
            sessions: Sessions::new(limits.max_open, limits.idle),
            statement: limits.statement,
        })
    }

    /// Sends the database text of every fault to this sink.
    pub fn set_log(&mut self, sink: Sink) {
        self.log = Some(sink);
    }

    /// How many plans the database has; their numbers are `0..plan_count()`.
    #[must_use]
    pub fn plan_count(&self) -> usize {
        self.plans.len()
    }

    /// The catalog that this database was opened with.
    #[must_use]
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Whether the transaction with this number is still open.
    pub fn is_open(&self, id: u64) -> bool {
        self.sessions.is_open(id)
    }

    /// How many transactions are open, or being opened.
    #[must_use]
    pub fn open_transactions(&self) -> usize {
        self.sessions.count()
    }
}
