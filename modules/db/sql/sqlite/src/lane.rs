//! The connections of one kind: writers (one, so writes queue in order) or readers
//! (a few, which run at the same time in WAL). A lease waits for a free connection
//! for at most the wait limit; a connection that stopped is replaced.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use v2_db::driver::Fault;

use crate::settings::Target;
use crate::worker::Worker;

pub(crate) struct Lane {
    target: Target,
    reader: bool,
    wait: Duration,
    permits: Arc<Semaphore>,
    idle: Mutex<Vec<Worker>>,
    /// Statements that a new connection runs first: the tables of `:memory:`.
    schema: Option<Arc<OnceLock<String>>>,
}

impl Lane {
    #[must_use]
    pub(crate) fn new(target: Target, reader: bool, size: usize, wait: Duration) -> Self {
        Self {
            target,
            reader,
            wait,
            permits: Arc::new(Semaphore::new(size)),
            idle: Mutex::new(Vec::with_capacity(size)),
            schema: None,
        }
    }

    #[must_use]
    pub(crate) fn with_schema(mut self, schema: Arc<OnceLock<String>>) -> Self {
        self.schema = Some(schema);
        self
    }

    /// A connection for one request or transaction.
    ///
    /// # Errors
    /// No connection is free within the wait limit, or the file cannot be opened.
    pub(crate) async fn lease(self: &Arc<Self>) -> Result<Lease, Fault> {
        let permit = self.permit().await?;
        let idle = loop {
            match self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop() {
                Some(worker) if worker.alive() => break Some(worker),
                Some(_) => continue,
                None => break None,
            }
        };
        let worker = match idle {
            Some(worker) => worker,
            None => {
                let schema = self.schema.as_ref().and_then(|schema| schema.get().cloned());
                Worker::start(self.target.clone(), self.reader, self.wait, schema).await?
            }
        };
        Ok(Lease {
            worker,
            keep: true,
            permit: Some(permit),
            lane: Arc::clone(self),
        })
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
            self.lane
                .idle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(self.worker.clone());
        }
        drop(self.permit.take());
    }
}
