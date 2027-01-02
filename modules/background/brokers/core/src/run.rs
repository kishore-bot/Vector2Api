//! The instance, the start of the module, and the connection that is made again
//! when it is lost.

use std::borrow::Cow;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{OnceCell, watch};
use tokio::time::{sleep, timeout};
use v2_db_use::{Param, Store, Time};
use v2_sdk::{Ask, AsyncHost, Call, Error, Host, Level, Reply, Val, Work};

use crate::inbox;
use crate::intake::Intake;
use crate::link::{Driver, Link};
use crate::settings::Config;
use crate::{receive, send, sign};

/// The places in `uses` of module.toml, after the four of the store.
const OPEN: usize = 4;
const PUBLISH: usize = 5;
const TAKE: usize = 6;
const FINISH: usize = 7;

const CONNECT: Duration = Duration::from_secs(20);
pub(crate) const SHORTEST: Duration = Duration::from_secs(1);
pub(crate) const LONGEST: Duration = Duration::from_secs(60);
/// A warning that repeats is written once in this time.
const QUIET: Duration = Duration::from_secs(30);
const CLEAN_EVERY: Duration = Duration::from_secs(600);

pub struct Core<D: Driver> {
    pub(crate) config: Config,
    pub(crate) store: Store,
    host: Host,
    events_open: Ask,
    pub(crate) publish: Ask,
    pub(crate) take: Ask,
    pub(crate) finish: Ask,
    started: OnceCell<()>,
    warned: Mutex<HashMap<&'static str, Instant>>,
    pub(crate) intake: OnceLock<Box<dyn Intake<D>>>,
    driver: PhantomData<fn() -> D>,
}

impl<D: Driver> Core<D> {
    /// `uses` of module.toml starts with the four of the store, then
    /// `events.open/1`, `events.publish/1`, `events.take/1` and `events.finish/1`.
    ///
    /// # Errors
    /// A service of `uses` is not there.
    pub fn open(config: Config, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let (tables, functions) = (inbox::tables(D::INBOX), inbox::functions(D::INBOX));
        Ok(Self {
            store: Store::open(uses, 0, &config.database, D::NAME, &tables, &functions)?,
            host: *host,
            events_open: uses.ask(OPEN)?,
            publish: uses.ask(PUBLISH)?,
            take: uses.ask(TAKE)?,
            finish: uses.ask(FINISH)?,
            config,
            started: OnceCell::new(),
            warned: Mutex::default(),
            intake: OnceLock::new(),
            driver: PhantomData,
        })
    }

    /// Set before [`Core::start`]; only the first one counts.
    pub fn set_intake(&self, intake: Box<dyn Intake<D>>) {
        let _ = self.intake.set(intake);
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Makes the table of ids known to the database module.
    ///
    /// # Errors
    /// The database module refused it.
    pub async fn load(&self) -> Result<(), Error> {
        self.store.load().await
    }

    /// The mark as the table holds it: services that share the table must not take
    /// the mark of another one for theirs.
    pub(crate) fn mark<'a>(&self, mark: &'a str) -> Cow<'a, str> {
        sign::mark_of(self.config.service.as_deref(), mark)
    }

    /// Runs `then` in one transaction with the mark, unless the mark is there.
    /// `then` gets the number of the transaction and gives what it made. A second
    /// caller with the same mark waits for the first to commit.
    ///
    /// # Errors
    /// Of the database or of `then`; nothing is stored then.
    pub async fn once(&self, mark: &str, then: impl AsyncFnOnce(i64) -> Result<String, Error>) -> Result<(), Error> {
        let mark = self.mark(mark);
        let mark = mark.as_ref();
        let transaction = self.store.begin().await?;
        let (_, new) = transaction.run(inbox::REMEMBER, None, &[mark.into()]).await?.put()?;
        if !new {
            return transaction.rollback().await;
        }
        let made = then(transaction.id()).await?;
        transaction.run(inbox::LINK, None, &[mark.into(), made.into()]).await?;
        transaction.commit().await
    }

    pub fn warn(&self, message: &str) {
        self.host.log(Level::Warn, &format!("{}: {message}", D::NAME));
    }

    /// At most one warning of a `kind` in half a minute.
    pub fn warn_rarely(&self, kind: &'static str, message: &str) {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.get(kind).is_none_or(|at| at.elapsed() >= QUIET) {
            warned.insert(kind, Instant::now());
            self.warn(message);
        }
    }
}

/// Ends the loops of one connection: the app stops, or the connection is lost.
pub(crate) struct Halt(pub(crate) watch::Sender<bool>);

impl Halt {
    pub(crate) fn set(&self) {
        self.0.send_replace(true);
    }

    pub(crate) fn is_set(&self) -> bool {
        *self.0.borrow()
    }

    pub(crate) async fn wait(&self) {
        // The sender is `self`, so the channel cannot close here.
        let _ = self.0.subscribe().wait_for(|set| *set).await;
    }

    /// Sleeps `time`, or less when the loops must end.
    pub(crate) async fn pause(&self, time: Duration) {
        tokio::select! {
            () = self.wait() => {}
            () = sleep(time) => {}
        }
    }
}

/// `prepare`: the table reaches the database module first.
pub(crate) fn load<D: Driver>(call: Call<Arc<Core<D>>>) -> Work {
    let core = Arc::clone(call.instance());
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Nothing)
    })
}

impl<D: Driver> Core<D> {
    fn receives(&self) -> bool {
        !self.config.receive.is_empty() || self.intake.get().is_some_and(|intake| !intake.sources().is_empty())
    }

    /// Checks the database and starts the connection of the process. For the
    /// `ready` service of a broker module.
    ///
    /// # Errors
    /// The table is missing, or `[events]` has another database.
    pub async fn start<T: Send + Sync + 'static>(self: &Arc<Self>, call: &Call<T>) -> Result<(), Error> {
        start(Arc::clone(self), call).await
    }
}

async fn serve<D: Driver>(core: &Core<D>, link: D::Link, host: &AsyncHost) {
    let halt = Halt(watch::Sender::new(false));
    let stop = host.stopping();
    let watch_stop = async {
        tokio::select! {
            () = stop => halt.set(),
            () = halt.wait() => {}
        }
    };
    let sending = async {
        if !core.config.send.is_empty() {
            send::run(core, &link, &halt, host).await;
        }
    };
    let receiving = async {
        // Also without anything to receive: a broker that keeps subscriptions
        // removes those of an earlier version here.
        let more = core.intake.get().map_or(&[][..], |intake| intake.sources());
        match link.listen(more).await {
            Ok(()) if core.receives() => receive::run(core, &link, &halt).await,
            Ok(()) => {}
            Err(fault) => {
                core.warn_rarely("receive", &format!("nothing can be received: {}", fault.text()));
                halt.set();
            }
        }
    };
    tokio::join!(watch_stop, sending, receiving);
    // A broker that is gone must not hold up the stop.
    let _ = timeout(Duration::from_millis(500), link.close()).await;
}

/// Connects, serves, and connects again, until the app stops.
async fn supervise<D: Driver>(core: Arc<Core<D>>, host: AsyncHost) {
    let stop = host.stopping();
    tokio::pin!(stop);
    let mut wait = SHORTEST;
    loop {
        let linked = tokio::select! {
            biased;
            () = &mut stop => return,
            linked = timeout(CONNECT, D::connect(&core.config)) => linked,
        };
        match linked {
            Ok(Ok(link)) => {
                let began = Instant::now();
                serve(&core, link, &host).await;
                if began.elapsed() >= LONGEST {
                    wait = SHORTEST;
                }
            }
            Ok(Err(fault)) => core.warn_rarely("connect", &format!("not connected: {}", fault.text())),
            Err(_) => core.warn_rarely("connect", "not connected: the broker did not answer. Check servers and tls"),
        }
        tokio::select! {
            biased;
            () = &mut stop => return,
            () = sleep(wait) => wait = (wait * 2).min(LONGEST),
        }
    }
}

/// Forgets old ids.
async fn clean<D: Driver>(core: Arc<Core<D>>, host: AsyncHost) {
    let stop = host.stopping();
    tokio::pin!(stop);
    loop {
        let age = core.config.keep_days.saturating_mul(86_400_000_000);
        let before: [Param; 1] = [Time(Time::now().0.saturating_sub(age)).into()];
        if let Err(error) = core.store.run(inbox::CLEAN, None, None, &before).await {
            core.warn_rarely("clean", &format!("old ids could not be removed ({})", error.code()));
        }
        tokio::select! {
            () = &mut stop => return,
            () = sleep(CLEAN_EVERY) => {}
        }
    }
}

async fn start<D: Driver, T: Send + Sync + 'static>(core: Arc<Core<D>>, call: &Call<T>) -> Result<(), Error> {
    let not_ready = |message: String| Error::failed("not_ready", format!("{}: {message}", D::NAME));
    core.store.load().await?;
    core.store.run(inbox::SEEN, None, None, &["".into()]).await.map_err(|error| {
        not_ready(format!("the table cannot be read; run `vector2 migrate` to make it ({})", error.code()))
    })?;
    // One transaction holds the id and the event, so both need one database.
    match core.events_open.ask(Val::List(Vec::new())).await? {
        Reply::Value(Val::Text(entry)) if entry == core.config.database => {}
        Reply::Value(Val::Text(entry)) => {
            return Err(not_ready(format!("set [{}] database = \"{entry}\", as [events] has it", D::NAME)));
        }
        _ => return Err(not_ready("events.open/1 gave another form. Update vector2api".into())),
    }
    if core.started.set(()).is_ok() {
        if core.config.send.is_empty() && !core.receives() {
            core.warn("neither send nor receive is set, so it does nothing");
            return Ok(());
        }
        let host = call.host().clone();
        call.background(clean(Arc::clone(&core), host.clone()))?;
        call.background(supervise(core, host))?;
    }
    Ok(())
}

/// `ready`: before the port is open. A broker that is down does not stop the start.
pub(crate) fn ready<D: Driver>(call: Call<Arc<Core<D>>>) -> Work {
    Box::pin(async move {
        call.instance().start(&call).await?;
        Ok(Reply::Nothing)
    })
}
