//! The instance of the module: its tables, settings and the engine services.

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, OnceCell};
use v2_db_use::{Answer, Fun, Param, Store, Transaction};
use v2_sdk::{Ask, Error, Host, Level, Reply, Val};

use crate::registry::Registry;
use crate::settings::JobSettings;
use crate::store;

/// The places of the engine services in `uses` of module.toml.
const WORKS: usize = 4;
const WORK: usize = 5;

const OLD_ENGINE: &str = "this engine does not run jobs yet. Update vector2api";

pub struct Core {
    pub(crate) store: Store,
    pub(crate) settings: JobSettings,
    pub(crate) host: Host,
    works: Option<Ask>,
    work: Option<Ask>,
    registry: OnceCell<Arc<Registry>>,
    /// A job was added in this process: look at once.
    pub(crate) wake: Notify,
    /// The runner of this process was started.
    pub(crate) started: OnceCell<()>,
    /// The places of that runner. `jobs run --workers N` changes them.
    pub(crate) places: Arc<AtomicUsize>,
    /// The runner of this process ended, which only a fault does.
    pub(crate) ended: Notify,
    /// When each kind of repeating warning was written last.
    warned: Mutex<HashMap<&'static str, Instant>>,
}

/// A warning that repeats is written once in this time.
const QUIET: Duration = Duration::from_secs(30);


impl Core {
    pub(crate) fn open(settings: JobSettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let store =
            Store::open(uses, 0, &settings.database, "jobs", &store::tables(), &store::functions())?;
        Ok(Self {
            store,
            works: uses.maybe_ask(WORKS)?,
            work: uses.maybe_ask(WORK)?,
            settings,
            host: *host,
            registry: OnceCell::new(),
            wake: Notify::new(),
            started: OnceCell::new(),
            places: Arc::default(),
            ended: Notify::new(),
            warned: Mutex::default(),
        })
    }

    pub(crate) async fn run(&self, fun: Fun, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, None, None, args).await
    }

    /// `transaction` is the number of the caller, so that the job is stored with
    /// the data of the caller or not at all.
    pub(crate) async fn run_in(&self, transaction: Option<i64>, fun: Fun, args: &[Param]) -> Result<Answer, Error> {
        self.store.run(fun, transaction, None, args).await
    }

    pub(crate) async fn begin(&self) -> Result<Transaction<'_>, Error> {
        self.store.begin().await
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

    /// The jobs of the app, asked once.
    ///
    /// # Errors
    /// An option of a job is wrong, or the engine is too old.
    pub(crate) async fn registry(&self) -> Result<&Arc<Registry>, Error> {
        self.registry
            .get_or_try_init(|| async {
                let works = self.works.ok_or_else(|| Error::refused("E_UNAVAILABLE", OLD_ENGINE))?;
                match works.ask(Val::list([Val::from("jobs")])).await? {
                    Reply::Value(value) => Registry::read(value).map(Arc::new),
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
