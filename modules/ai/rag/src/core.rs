//! The instance of the module: its tables, settings and the other modules.

use std::sync::Arc;

use tokio::sync::{OnceCell, Semaphore};
use v2_db_use::{FixedAnswer, FixedStore, Fun, Param, Store};
use v2_sdk::{Ask, Error, Host, Level, Val};

use crate::errors::invalid;
use crate::settings::RagSettings;
use crate::store::{ddl, functions, sql, tables};
use crate::whole::Cache;

/// The places in `uses` of module.toml.
const FIXED: usize = 4;
const EMBED: usize = 6;
const CHAT: usize = 7;
const JOBS: usize = 8;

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
    pub(crate) fixed: FixedStore,
    pub(crate) settings: RagSettings,
    host: Host,
    pub(crate) embed: Ask,
    pub(crate) chat: Ask,
    pub(crate) jobs: Option<Jobs>,
    /// How many embedding calls go at once.
    pub(crate) embedding: Semaphore,
    pub(crate) cache: Cache,
    /// The runner of queued puts was started.
    pub(crate) started: OnceCell<()>,
}

impl Core {
    pub(crate) fn open(settings: RagSettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let database = settings.database.as_str();
        let store = Store::open(uses, 0, database, "rag", &tables::tables(), &functions::functions())?;
        let steps = ddl::steps(settings.dimensions, &settings.language)
            .ok_or_else(|| invalid("[rag] dimensions has no schema step"))?;
        let statements = sql::statements(&settings.language);
        let fixed = FixedStore::open(uses, FIXED, database, "rag", &statements, &steps)?;
        let found = |at: usize| uses.maybe_ask(JOBS + at);
        let jobs = match (found(0)?, found(1)?, found(2)?, found(3)?, found(4)?) {
            (Some(open), Some(put), Some(take), Some(renew), Some(finish)) => {
                Some(Jobs { open, put, take, renew, finish })
            }
            _ => None,
        };
        Ok(Self {
            store,
            fixed,
            embed: uses.ask(EMBED)?,
            chat: uses.ask(CHAT)?,
            jobs,
            embedding: Semaphore::new(settings.embed_parallel),
            cache: Cache::default(),
            started: OnceCell::new(),
            settings,
            host: *host,
        })
    }

    /// A fixed statement for this tenant.
    pub(crate) async fn fixed_run(
        &self,
        fun: Fun,
        transaction: Option<i64>,
        tenant: &str,
        args: &[Param],
    ) -> Result<FixedAnswer, Error> {
        self.fixed.run(fun, transaction, Some(tenant), args).await
    }

    /// Never given any text of a document.
    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}

/// The instance as the services share it.
pub(crate) type Shared = Arc<Core>;

/// The caller cell of the engine: who asks, and the cell itself for the gateway.
pub(crate) struct Asker {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) cell: Val,
}

impl Asker {
    /// The asker of a stored row, for a queued put.
    pub(crate) fn stored(tenant: String, user: String) -> Self {
        // The gateway wants a user; a caller without one is named after the module.
        let user = if user.is_empty() { "rag".to_owned() } else { user };
        let cell = Val::list([Val::Int(0), Val::from(tenant.as_str()), Val::from(user.as_str()), Val::list([])]);
        Self { tenant, user, cell }
    }
}
