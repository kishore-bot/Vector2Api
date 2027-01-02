//! One thread for one connection. SQLite calls block, so every call runs here and
//! never on the async runtime. A job is a closure; its answer goes back on a oneshot.
//! The statement limit is a progress handler that reads a deadline set per job.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot};
use v2_db::driver::Fault;

use crate::functions;
use crate::lane::Schema;
use crate::settings::Target;

/// Jobs that may wait for the thread. One request leases a connection, so this only
/// holds a rollback that a dropped transaction still owes.
const QUEUE: usize = 16;

/// How many SQLite steps run between two looks at the deadline.
const LOOK_EVERY: i32 = 10_000;

pub(crate) type Job = Box<dyn FnOnce(&mut Conn) + Send>;

/// One open connection and its deadline.
pub(crate) struct Conn {
    pub(crate) db: Connection,
    /// Nanoseconds after `base` when the running statement must stop; 0 for none.
    limit: Arc<AtomicU64>,
    base: Instant,
}

impl Conn {
    /// Sets the statement limit for the calls that come next.
    pub(crate) fn arm(&self, limit: Duration) {
        let at = self.base.elapsed().saturating_add(limit);
        self.limit.store(nanos(at).max(1), Ordering::Relaxed);
    }

    pub(crate) fn disarm(&self) {
        self.limit.store(0, Ordering::Relaxed);
    }
}

fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// How many connections of a lane are open, until the thread of each has closed it.
#[derive(Default)]
pub(crate) struct Open {
    count: Mutex<usize>,
    closed: Condvar,
}

impl Open {
    fn one(self: &Arc<Self>) -> Opened {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Opened(Arc::clone(self))
    }

    /// Waits until all are closed, at most for `patience`.
    pub(crate) fn wait(&self, patience: Duration) {
        let count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.closed.wait_timeout_while(count, patience, |count| *count > 0));
    }
}

/// One of them. Dropped: it is closed.
struct Opened(Arc<Open>);

impl Drop for Opened {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.closed.notify_all();
    }
}

/// A thread that owns a connection. Clones share the same thread.
#[derive(Clone)]
pub(crate) struct Worker {
    jobs: mpsc::Sender<Job>,
    /// Jobs that are queued or run. A caller that left does not take its job back.
    pending: Arc<AtomicUsize>,
    /// A transaction stayed open on the connection: nobody takes it again.
    broken: Arc<AtomicBool>,
    /// How much of the schema of a memory database this connection has run.
    schema_seen: usize,
}

impl Worker {
    /// Opens the file on a new thread. The open itself blocks, so it is done there.
    ///
    /// # Errors
    /// The file cannot be opened: the text says why.
    pub(crate) async fn start(
        target: Target,
        reader: bool,
        wait: Duration,
        open_now: &Arc<Open>,
    ) -> Result<Self, Fault> {
        let counted = open_now.one();
        let (jobs, inbox) = mpsc::channel::<Job>(QUEUE);
        let (ready, opened) = oneshot::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("vector2-sqlite".into())
            .spawn(move || {
                // First here, so last to go: after the connection.
                let _counted = counted;
                let mut conn = match open(&target, reader, wait) {
                    Ok(conn) => conn,
                    Err(error) => {
                        let _ = ready.send(Err(error.to_string()));
                        return;
                    }
                };
                let _ = ready.send(Ok(()));
                serve(&mut conn, inbox);
            })
            .map_err(|error| Fault::Broken(error.to_string()))?;
        match opened.await {
            Ok(Ok(())) => Ok(Self { jobs, pending: Arc::default(), broken: Arc::default(), schema_seen: 0 }),
            Ok(Err(text)) => Err(Fault::Unavailable(format!("sqlite cannot open the database: {text}"))),
            Err(_) => Err(Fault::Broken("the database thread stopped while it opened".into())),
        }
    }

    /// Runs `schema` when it grew since this connection last ran it. Every statement
    /// of it says `IF NOT EXISTS`.
    ///
    /// # Errors
    /// A statement of the schema fails.
    pub(crate) async fn keep_schema(&mut self, schema: &Schema) -> Result<(), Fault> {
        if schema.len.load(Ordering::Acquire) == self.schema_seen {
            return Ok(());
        }
        let text = schema.text();
        let length = text.len();
        self.call(move |conn| conn.db.execute_batch(&text))
            .await?
            .map_err(|error| Fault::Unavailable(format!("sqlite cannot make the tables: {error}")))?;
        self.schema_seen = length;
        Ok(())
    }

    /// True while the thread still takes jobs.
    pub(crate) fn alive(&self) -> bool {
        !self.jobs.is_closed() && !self.broken.load(Ordering::Acquire)
    }

    /// Says from the thread that the connection is of no use any more.
    pub(crate) fn mark(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.broken)
    }

    /// How many jobs wait or run.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    /// True while a job waits or runs, also one that nobody waits for.
    pub(crate) fn busy(&self) -> bool {
        self.pending.load(Ordering::Acquire) > 0
    }

    /// Runs `work` on the thread and waits for its answer.
    ///
    /// # Errors
    /// The thread stopped: a broken connection, never a statement's own fault.
    pub(crate) async fn call<T, F>(&self, work: F) -> Result<T, Fault>
    where
        F: FnOnce(&mut Conn) -> T + Send + 'static,
        T: Send + 'static,
    {
        heard(self.hand(work).await?).await
    }

    /// Gives `work` to the thread, behind what it has already. Its answer is waited for
    /// with [`heard`].
    ///
    /// # Errors
    /// The thread stopped.
    pub(crate) async fn hand<T, F>(&self, work: F) -> Result<oneshot::Receiver<T>, Fault>
    where
        F: FnOnce(&mut Conn) -> T + Send + 'static,
        T: Send + 'static,
    {
        let (answer, received) = oneshot::channel();
        let pending = Arc::clone(&self.pending);
        let job: Job = Box::new(move |conn| {
            let out = work(conn);
            // Before the answer: a caller that has it sees a free connection.
            pending.fetch_sub(1, Ordering::Release);
            let _ = answer.send(out);
        });
        // Room first: nothing is counted for a caller that leaves while it waits.
        let room = self.jobs.reserve().await.map_err(|_| Fault::Broken("the database thread stopped".into()))?;
        self.pending.fetch_add(1, Ordering::Release);
        room.send(job);
        Ok(received)
    }

    /// Queues a job without waiting. Used by a transaction that is dropped: its
    /// rollback runs before anything else on the thread. A full queue is waited for
    /// on a plain thread, so the rollback is never skipped.
    pub(crate) fn queue(&self, job: Job) {
        let pending = Arc::clone(&self.pending);
        pending.fetch_add(1, Ordering::Release);
        let job: Job = Box::new(move |conn| {
            job(conn);
            pending.fetch_sub(1, Ordering::Release);
        });
        match self.jobs.try_send(job) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
            Err(mpsc::error::TrySendError::Full(job)) => {
                let jobs = self.jobs.clone();
                let _ = std::thread::Builder::new().name("vector2-sqlite-end".into()).spawn(move || {
                    let _ = jobs.blocking_send(job);
                });
            }
        }
    }
}

/// The answer of a job that the thread has.
///
/// # Errors
/// The thread stopped while it ran.
pub(crate) async fn heard<T>(answer: oneshot::Receiver<T>) -> Result<T, Fault> {
    answer.await.map_err(|_| Fault::Broken("the database thread stopped during a statement".into()))
}

fn serve(conn: &mut Conn, mut inbox: mpsc::Receiver<Job>) {
    while let Some(job) = inbox.blocking_recv() {
        job(conn);
    }
}

/// Opens one connection with the settings of the module: foreign keys on, WAL for a
/// file, the wait for locks, and the statement limit.
fn open(target: &Target, reader: bool, wait: Duration) -> Result<Conn, rusqlite::Error> {
    let mut db = match target {
        Target::Memory => Connection::open_in_memory()?,
        Target::File(path) => Connection::open(path)?,
    };
    db.busy_timeout(wait)?;
    db.pragma_update(None, "foreign_keys", true)?;
    if let Target::File(_) = target {
        db.pragma_update(None, "journal_mode", "WAL")?;
    }
    if reader {
        db.pragma_update(None, "query_only", true)?;
    }
    functions::register(&db)?;
    db.set_prepared_statement_cache_capacity(128);
    let base = Instant::now();
    let limit = Arc::new(AtomicU64::new(0));
    let watch = Arc::clone(&limit);
    db.progress_handler(LOOK_EVERY, Some(move || overdue(&watch, base)))?;
    Ok(Conn { db, limit, base })
}

/// True once the running statement passed its deadline. SQLite then stops it.
fn overdue(limit: &AtomicU64, base: Instant) -> bool {
    let at = limit.load(Ordering::Relaxed);
    at != 0 && nanos(base.elapsed()) > at
}
