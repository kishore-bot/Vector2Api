//! The connections of one kind: writers (one, so writes queue in order) or readers
//! (a few, which run at the same time in WAL). A lease waits for a free connection
//! for at most the wait limit; a connection that stopped is replaced.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use v2_db::driver::Fault;

use crate::settings::Target;
use crate::worker::{Open, Worker};

/// The tables of `:memory:`. A load can add to them while connections are open.
#[derive(Default)]
pub(crate) struct Schema {
    /// The length of `text`, so that a lease takes the lock only when it grew.
    pub(crate) len: AtomicUsize,
    text: Mutex<String>,
}

impl Schema {
    /// Adds the statements that are not there yet.
    pub(crate) fn add(&self, statements: impl Iterator<Item = String>) {
        let mut held = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        for statement in statements {
            if !held.contains(&statement) {
                held.push_str(&statement);
            }
        }
        self.len.store(held.len(), Ordering::Release);
    }

    pub(crate) fn text(&self) -> String {
        self.text.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// How long the end of a lane waits for its connections to close. A statement that
/// nobody waits for may still run on one.
const CLOSING: Duration = Duration::from_secs(2);

pub(crate) struct Lane {
    target: Target,
    reader: bool,
    wait: Duration,
    permits: Arc<Semaphore>,
    /// How many connections stay, at most.
    size: usize,
    idle: Mutex<Vec<Worker>>,
    open: Arc<Open>,
    /// Statements that a new connection runs first: the tables of `:memory:`.
    schema: Option<Arc<Schema>>,
}

impl Lane {
    #[must_use]
    pub(crate) fn new(target: Target, reader: bool, size: usize, wait: Duration) -> Self {
        Self {
            target,
            reader,
            wait,
            permits: Arc::new(Semaphore::new(size)),
            size,
            idle: Mutex::new(Vec::with_capacity(size)),
            open: Arc::default(),
            schema: None,
        }
    }

    #[must_use]
    pub(crate) fn with_schema(mut self, schema: Arc<Schema>) -> Self {
        self.schema = Some(schema);
        self
    }

    /// A connection for one request or transaction.
    ///
    /// # Errors
    /// No connection is free within the wait limit, or the file cannot be opened.
    pub(crate) async fn lease(self: &Arc<Self>) -> Result<Lease, Fault> {
        let permit = self.permit().await?;
        let idle = self.free();
        let mut worker = match idle {
            Some(worker) => worker,
            None => Worker::start(self.target.clone(), self.reader, self.wait, &self.open).await?,
        };
        if let Some(schema) = &self.schema {
            worker.keep_schema(schema).await?;
        }
        Ok(Lease {
            worker,
            keep: true,
            permit: Some(permit),
            lane: Arc::clone(self),
        })
    }

    /// A free connection, the last used first. One that still runs the statement of
    /// a caller that left is passed over; it is taken only when no other may be made.
    fn free(&self) -> Option<Worker> {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(Worker::alive);
        if let Some(at) = idle.iter().rposition(|worker| !worker.busy()) {
            return Some(idle.remove(at));
        }
        // A memory database lives in its connection: no other one has its rows.
        let another = idle.len() < self.size && !matches!(self.target, Target::Memory);
        if another { None } else { idle.pop() }
    }

    async fn permit(&self) -> Result<OwnedSemaphorePermit, Fault> {
        if let Ok(permit) = Arc::clone(&self.permits).try_acquire_owned() {
            return Ok(permit);
        }
        let waited = tokio::time::timeout(self.wait, Arc::clone(&self.permits).acquire_owned()).await;
        match waited {
            Err(_) => Err(Fault::Unavailable(
                "no database connection is free in time; raise readers or wait".into(),
            )),
            Ok(Err(_)) => Err(Fault::Broken("the connection pool is closed".into())),
            Ok(Ok(permit)) => Ok(permit),
        }
    }
}

impl Drop for Lane {
    /// The last connection removes the `-wal` and `-shm` of the file by their names. Who
    /// closed a database may make a new one with that name, so it is not closed before.
    fn drop(&mut self) {
        self.idle.get_mut().unwrap_or_else(PoisonError::into_inner).clear();
        self.open.wait(CLOSING);
    }
}

/// A connection in use. Dropped, it goes back to the lane, unless `discard` was
/// called. The permit is released after the connection is back.
pub(crate) struct Lease {
    worker: Worker,
    keep: bool,
    permit: Option<OwnedSemaphorePermit>,
    lane: Arc<Lane>,
}

impl Lease {
    pub(crate) fn worker(&self) -> &Worker {
        &self.worker
    }

    /// Closes the connection instead of giving it back: for a fault that leaves it
    /// in an unknown state.
    pub(crate) fn discard(&mut self) {
        self.keep = false;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.keep && self.worker.alive() {
            let mut idle = self.lane.idle.lock().unwrap_or_else(PoisonError::into_inner);
            // One more than the size was made beside a busy one: it ends here.
            if idle.len() < self.lane.size {
                idle.push(self.worker.clone());
            }
        }
        drop(self.permit.take());
    }
}
