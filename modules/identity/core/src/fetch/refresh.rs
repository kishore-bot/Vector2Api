//! One own thread that loads the keys at the start and again in the background.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::watch;
use v2_client::{Client, Options};

use crate::error::Setup;
use crate::fetch::Source;
use crate::keys::{KeyStore, MIN_FORCED_GAP};

/// When the next load is due. Plain arithmetic, so that it can be tested.
pub(crate) struct Schedule {
    interval: Duration,
    last: Option<Instant>,
    failures: u32,
}

impl Schedule {
    pub(crate) fn new(interval: Duration) -> Self {
        Self { interval, last: None, failures: 0 }
    }

    pub(crate) fn done(&mut self, at: Instant, ok: bool) {
        self.last = Some(at);
        self.failures = if ok { 0 } else { self.failures.saturating_add(1) };
    }

    /// The time of the next load. After a failure: 1, 2, 4 ... 30 seconds. A wish
    /// of a token brings it forward, but never closer to the last load than
    /// `MIN_FORCED_GAP`.
    pub(crate) fn next(&self, now: Instant, wanted: bool) -> Instant {
        let Some(last) = self.last else {
            return now;
        };
        if self.failures > 0 {
            let pause = Duration::from_secs(1 << (self.failures - 1).min(5)).min(MIN_FORCED_GAP);
            return last + pause.min(self.interval);
        }
        let regular = last + self.interval;
        if wanted { regular.min(last + MIN_FORCED_GAP) } else { regular }
    }
}

/// The refresh thread of one instance. Dropping it stops and joins the thread.
pub struct Refresher {
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Refresher {
    /// Starts the thread. Each job is loaded at once and then every `interval`.
    /// `log` gets the fixed text of a load that failed.
    ///
    /// # Errors
    /// The thread cannot start, or the certificates cannot be read.
    pub fn start(
        jobs: Vec<(Source, Arc<KeyStore>, Duration, Options)>,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self, Setup> {
        let failed = Setup("the key refresh thread could not start");
        // A client's connections belong to the runtime that dialed them, so this one is not shared.
        let jobs = jobs
            .into_iter()
            .map(|(source, store, interval, options)| {
                let client = Client::new(options).map_err(|_| Setup("the ca file or the system certificates cannot be read"))?;
                Ok((source, store, interval, client))
            })
            .collect::<Result<Vec<_>, Setup>>()?;
        // After the clients: an error above must not drop a runtime inside `open`.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| failed)?;
        let (stop, stopped) = watch::channel(false);
        let log = Arc::new(log);
        let thread = std::thread::Builder::new()
            .name("v2-jwks".into())
            .spawn(move || {
                runtime.block_on(async {
                    let mut tasks = tokio::task::JoinSet::new();
                    for (source, store, interval, client) in jobs {
                        tasks.spawn(keep(source, store, Schedule::new(interval), client, log.clone()));
                    }
                    let mut stopped = stopped;
                    // An error means that the sender is gone, which is a stop too.
                    let _ = stopped.wait_for(|stop| *stop).await;
                });
                // A name lookup may still run on a helper thread.
                runtime.shutdown_timeout(Duration::from_secs(2));
            })
            .map_err(|_| failed)?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for Refresher {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(thread) = self.thread.take() {
            // A panic of the thread has been printed already.
            let _ = thread.join();
        }
    }
}

async fn keep(
    source: Source,
    store: Arc<KeyStore>,
    mut schedule: Schedule,
    client: Client,
    log: Arc<impl Fn(&str) + Send + Sync>,
) {
    loop {
        let now = Instant::now();
        let due = schedule.next(now, store.is_wanted());
        if due > now {
            tokio::select! {
                () = tokio::time::sleep(due - now) => {}
                // A wish came: the time of the next load is worked out again.
                () = store.wake.notified() => continue,
            }
        }
        store.take_wanted();
        let result = source.load(&client, &store).await;
        schedule.done(Instant::now(), result.is_ok());
        if let Err(why) = result {
            log(why.0);
        }
    }
}
