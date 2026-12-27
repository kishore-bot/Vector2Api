//! The instance of the module: the settings, the statements and the database.

use std::sync::Arc;

use v2_db_use::{FixedAnswer, FixedStore, Fun, Param, Reason, reason};
use v2_sdk::{Error, Host, Level};

use crate::settings::Config;
use crate::statements::{self, Funs};

pub struct Core {
    pub(crate) config: Config,
    pub(crate) fixed: FixedStore,
    /// In the order of the layers.
    pub(crate) funs: Vec<Funs>,
    host: Host,
}

pub(crate) type Shared = Arc<Core>;

impl Core {
    pub(crate) fn open(config: Config, host: &Host) -> Result<Self, Error> {
        let made = statements::make(&config.layers);
        let fixed = FixedStore::open(host.uses(), 0, &config.database, "geo", &made.statements, &made.steps)?;
        Ok(Self { fixed, funs: made.funs, host: *host, config })
    }

    /// A statement for this tenant. What the database says about a failure goes
    /// to the log, not to the client.
    pub(crate) async fn run(
        &self,
        fun: Fun,
        transaction: Option<i64>,
        tenant: &str,
        args: &[Param],
    ) -> Result<FixedAnswer, Error> {
        self.fixed.run(fun, transaction, Some(tenant), args).await.map_err(|error| match reason(&error) {
            Reason::Busy => Error::refused("E_UNAVAILABLE", "the database is busy; try again"),
            Reason::Invalid => Error::refused("E_VALIDATION", "the database refused a value, such as a shape that is not valid"),
            _ => {
                self.host.log(Level::Error, &format!("geo: {} failed ({})", fun.0, error.code()));
                Error::failed("geo", "the maps could not be read")
            }
        })
    }
}
