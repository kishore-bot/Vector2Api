//! The instance of the module: its tables, settings and the engine services.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, OnceCell};
use v2_db_use::{Answer, Fun, Param, Store, Transaction};
use v2_sdk::{Ask, Error, Host, Level};

use crate::combine::Combiner;
use crate::registry::Registry;
use crate::run::Keyed;
use crate::settings::EventSettings;
use crate::store;

/// The places of the engine services in `uses` of module.toml.
const WORKS: usize = 4;
const WORK: usize = 5;

const OLD_ENGINE: &str = "this engine does not run listeners yet. Update vector2api";
/// A warning that repeats is written once in this time.
const QUIET: Duration = Duration::from_secs(30);

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: EventSettings,
    pub(crate) host: Host,
    works: Option<Ask>,
    work: Option<Ask>,
    registry: OnceCell<Arc<Registry>>,
    /// An event was stored in this process: look for it soon.
    pub(crate) stored: Notify,
    /// A delivery may be free: the runner looks at once.
    pub(crate) ready: Notify,
    /// Events got their place: the live readers look at once.
    pub(crate) placed: Notify,
    /// The loops of this process were started.
    pub(crate) started: OnceCell<()>,
    warned: Mutex<HashMap<&'static str, Instant>>,
    /// The keyed ends that wait, and the lock of the counter row in this process.
    pub(crate) ends: Combiner<Keyed>,
}

impl Core {
    pub(crate) fn open(settings: EventSettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let tables = store::tables();
        let store = Store::open(uses, 0, &settings.database, "events", &tables, &store::functions())?;
        Ok(Self {
            store,
            works: uses.maybe_ask(WORKS)?,
            work: uses.maybe_ask(WORK)?,
            settings,
            host: *host,
            registry: OnceCell::new(),
            stored: Notify::new(),
            ready: Notify::new(),
            placed: Notify::new(),
            started: OnceCell::new(),
            warned: Mutex::default(),
            ends: Combiner::default(),
        })
    }

    pub(crate) async fn run(&self, fun: Fun, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, None, None, args).await
    }

    /// `transaction` is the number of the caller, so that the event is stored with
    /// the data of the caller or not at all.
    pub(crate) async fn run_in(&self, transaction: Option<i64>, fun: Fun, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, transaction, None, args).await
    }

    pub(crate) async fn begin(&self) -> Result<Transaction<'_>, Error> {
        self.store.begin().await
    }

    /// The service of a split app, for the functions on events.
    pub(crate) fn service(&self) -> Param {
        self.settings.service.clone().into()
    }

    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }

    pub(crate) fn warn_rarely(&self, kind: &'static str, message: &str) {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.get(kind).is_none_or(|at| at.elapsed() >= QUIET) {
            warned.insert(kind, Instant::now());
            self.warn(message);
        }
    }

    /// The listeners of the app, asked once.
    ///
    /// # Errors
    /// An option is wrong, the app is not running yet, or the engine is too old.
    pub(crate) async fn registry(&self) -> Result<&Arc<Registry>, Error> {
        self.registry
            .get_or_try_init(|| async {
                let works = self.works.ok_or_else(|| Error::refused("E_UNAVAILABLE", OLD_ENGINE))?;
                match works.ask(v2_sdk::Val::list([v2_sdk::Val::from("events")])).await? {
                    v2_sdk::Reply::Value(value) => Registry::read(value).map(Arc::new),
                    _ => Err(Error::failed("bad_answer", "engine.works/1 gave no list. Update vector2api")),
                }
            })
            .await
    }

    /// The service that runs a marked method.
    pub(crate) fn engine_work(&self) -> Result<Ask, Error> {
        self.work.ok_or_else(|| Error::refused("E_UNAVAILABLE", OLD_ENGINE))
    }
}
