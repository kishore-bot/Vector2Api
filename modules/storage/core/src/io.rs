//! Disk and provider jobs on the blocking pool, with a limit per entry. The permit
//! moves into the job, so a call that is cancelled does not give its slot back
//! while its thread still works.

use std::sync::Arc;

use tokio::sync::Semaphore;
use v2_sdk::Error;

use crate::error::failed;

#[derive(Clone)]
pub struct Jobs(Arc<Semaphore>);

impl Jobs {
    pub fn new(limit: usize) -> Self {
        Self(Arc::new(Semaphore::new(limit)))
    }

    /// Runs `job` on the blocking pool once a slot is free. The error of a job
    /// that panicked is a plain failure; its text goes to the log, not the client.
    pub async fn run<T, F>(&self, job: F) -> Result<T, Error>
    where
        F: FnOnce() -> Result<T, Error> + Send + 'static,
        T: Send + 'static,
    {
        let permit = Arc::clone(&self.0).acquire_owned().await.map_err(|_| failed("the storage is closing"))?;
        let handle = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            job()
        });
        match handle.await {
            Ok(result) => result,
            Err(_) => Err(failed("a disk job stopped; see the log")),
        }
    }
}
