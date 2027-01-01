//! `Storage`: the state of one module instance. It holds one backend for each
//! entry of its kind, and the table of open uploads and streams. Cheap to clone:
//! every call keeps a copy.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;
use v2_sdk::Error;

use crate::asker::Asker;
use crate::backend::{Backend, Upload};
use crate::buffer::Budget;
use crate::error::{busy, failed, uncertain};
use crate::io::Jobs;
use crate::limits::{DEFAULT_UPLOAD_MEMORY, JOBS, MAX_ABORTS, MAX_UPLOADS, STOP_SECONDS, SWEEP_SECONDS};
use crate::owner::Owner;
use crate::pending::Pending;
use crate::settings::{Entries, Settings};
use crate::table::{self, Shared, Slot, Warn};

/// One entry and its backend.
pub(crate) struct Entry<B> {
    pub name: String,
    pub settings: Settings,
    pub backend: B,
}

pub(crate) struct Inner<B: Backend> {
    pub entries: Vec<Entry<B>>,
    pub shared: Shared,
    /// Commits that run at once, also those whose caller has left.
    commits: Arc<Semaphore>,
    /// Whether the timer of the sweep runs.
    timing: AtomicBool,
}

/// When the module stops, what is still open is cancelled, so that no provider
/// keeps half an upload. This runs after the thread of the instance has ended, so
/// it uses a thread and a runtime of its own, and waits a few seconds at most.
impl<B: Backend> Drop for Inner<B> {
    fn drop(&mut self) {
        let (left, warn) = {
            let mut table = table::lock(&self.shared);
            (table.drain_uploads(), table.warn())
        };
        if left.is_empty() {
            return;
        }
        let worker = std::thread::Builder::new().name("v2-storage-stop".to_owned()).spawn(move || cancel_all(left, warn));
        if let Ok(worker) = worker {
            // A panic in an abort must not stop the shutdown.
            let _ = worker.join();
        }
    }
}

fn cancel_all(uploads: Vec<Box<dyn Upload>>, warn: Option<Warn>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return;
    };
    runtime.block_on(async move {
        let mut aborts = JoinSet::new();
        for mut upload in uploads {
            let warn = warn.clone();
            aborts.spawn(async move {
                let mut done = upload.abort().await;
                for _ in 1..MAX_ABORTS {
                    if done.is_ok() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    done = upload.abort().await;
                }
                if let (Err(error), Some(warn)) = (done, warn) {
                    warn(&format!("an upload could not be cancelled at the stop, its parts may stay at the provider: {}", error.message()));
                }
            });
        }
        let limit = Duration::from_secs(STOP_SECONDS);
        let _ = tokio::time::timeout(limit, async { while aborts.join_next().await.is_some() {} }).await;
    });
    runtime.shutdown_timeout(Duration::from_millis(500));
}

/// The instance of a storage module: every entry of its kind, and the open files.
pub struct Storage<B: Backend>(pub(crate) Arc<Inner<B>>);

impl<B: Backend> Clone for Storage<B> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<B: Backend> Storage<B> {
    /// Makes the backends of the entries of this kind. Opens no connection.
    pub fn new(entries: Entries) -> Result<Self, Error> {
        let own: Vec<_> = entries.into_vec().into_iter().filter(|named| named.settings.kind == B::KIND).collect();
        let memory = own.iter().filter_map(|named| named.settings.upload_memory).max();
        let budget = Budget::new(memory.unwrap_or(DEFAULT_UPLOAD_MEMORY));
        let mut found = Vec::new();
        for named in own {
            let backend = B::open(&named.settings, Jobs::new(JOBS), budget.clone())?;
            found.push(Entry { name: named.name, settings: named.settings, backend });
        }
        Ok(Self(Arc::new(Inner {
            entries: found,
            shared: table::shared(),
            commits: Arc::new(Semaphore::new(MAX_UPLOADS)),
            timing: AtomicBool::new(false),
        })))
    }

    /// The entry called `name`. `""` is `[storage]`.
    pub(crate) fn entry(&self, name: &str) -> Result<&Entry<B>, Error> {
        self.0
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| Error::failed("unknown_entry", format!("no storage entry named {name:?} of this kind")))
    }

    /// Where a line for the operator goes, such as the log of the app.
    pub fn warn_with(&self, warn: impl Fn(&str) + Send + Sync + 'static) {
        table::lock(&self.0.shared).warn_with(Arc::new(warn));
    }

    pub(crate) fn shared(&self) -> Shared {
        Arc::clone(&self.0.shared)
    }

    /// Cleans now, and starts the timer that cleans when no call comes. Every path
    /// that opens an upload or a stream calls this. It cannot start in `new`: the
    /// runtime of the instance does not exist yet then.
    pub(crate) fn sweep(&self) {
        if !self.0.timing.swap(true, Ordering::Relaxed) {
            // A weak hold: the timer must not keep the module alive.
            let weak = Arc::downgrade(&self.0);
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(SWEEP_SECONDS));
                loop {
                    tick.tick().await;
                    let Some(inner) = weak.upgrade() else { return };
                    Storage(inner).clean();
                }
            });
        }
        self.clean();
    }

    /// Aborts the uploads that went idle, and those that cut-short calls left.
    fn clean(&self) {
        let gone = table::lock(&self.shared()).sweep(Instant::now());
        for (upload, failed) in gone {
            let pending = Pending::new(self.shared(), Slot::new(Owner::Link, "", upload));
            // If the module stops while this runs, the upload goes back to the table.
            tokio::spawn(async move {
                // Nobody waits for the result.
                let _ = pending.abort(failed).await;
            });
        }
    }

    /// A place for one commit. Ask for it before the upload leaves the table, so a
    /// refused caller can try again.
    pub(crate) fn commit_place(&self) -> Result<OwnedSemaphorePermit, Error> {
        Arc::clone(&self.0.commits).try_acquire_owned().map_err(|_| busy())
    }
}

/// Makes the file, in a task of the module: a caller who leaves does not stop it
/// half way. A commit that fails is cancelled at the provider.
pub(crate) async fn commit(mut pending: Pending, place: OwnedSemaphorePermit) -> Result<(), Error> {
    // A stop of the app waits for the commit too.
    let hold = v2_sdk::hold();
    let task = tokio::spawn(async move {
        let _hold = hold;
        let _place = place;
        let done = pending.slot()?.body.commit().await;
        match done {
            Ok(()) => drop(pending.finish()?),
            // The first error is the one the caller needs.
            Err(_) => drop(pending.abort(0).await),
        }
        done
    });
    task.await.unwrap_or_else(|_| Err(uncertain()))
}

/// The signing key of an entry. Without it, links cannot be made or read.
pub(crate) fn signing(settings: &Settings) -> Result<&[u8], Error> {
    settings.signing_key.as_deref().ok_or_else(|| {
        failed("storage signing_key is not set, so links cannot be signed. Use `vector2 secrets set storage.signing_key --flavor FLAVOR`")
    })
}

/// The address of share links: the link prefix and `/share`.
pub(crate) fn share_prefix(settings: &Settings) -> String {
    format!("{}/share", settings.link_prefix)
}

/// The key of a client path in the tenant of the caller.
pub(crate) fn file_key(who: &Option<Asker>, path: &str) -> Result<crate::path::Key, Error> {
    crate::path::Key::file(&Asker::tenant(who)?.tenant, path)
}

/// Seconds for a link: above 0 and at most the limit of the entry.
pub(crate) fn seconds_in(seconds: i64, max: u64) -> Result<u64, Error> {
    match u64::try_from(seconds) {
        Ok(value) if (1..=max).contains(&value) => Ok(value),
        _ => Err(crate::query::bad_seconds(max)),
    }
}
