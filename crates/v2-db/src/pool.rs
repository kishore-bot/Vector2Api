use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout};
use v2_core::profile::{self, Checkpoint};

use crate::connect::{Connector, Settings};
use crate::connection::{Connection, STOP_TIMEOUT};
use crate::{Error, Param, Rows};

/// A connection that nobody needed for so long is closed.
const IDLE: Duration = Duration::from_secs(300);
/// The server stops a slow statement itself. This much later we stop waiting,
/// for the case that the server cannot be reached any more.
const GRACE: Duration = Duration::from_secs(1);
/// A statement that somebody gave up may take this much longer. Most end in
/// this time, and a new connection costs more than that.
const LAST_CHANCE: Duration = Duration::from_millis(20);

/// Connections that are shared by all requests. Cheap to clone.
#[derive(Clone)]
pub struct Pool {
    shared: Arc<Shared>,
    observe: Option<QueryObserver>,
}

/// A diagnostic callback for each data statement passed to a connection.
pub type QueryObserver = Arc<dyn Fn(&str) + Send + Sync>;

/// A worker's snapshot. Connecting and cleaning sessions have permits but no live lease.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolStats {
    pub capacity: u32,
    pub in_use: usize,
    pub idle: usize,
    pub waiting: u64,
    /// Cumulative permit wait timeouts, excluding statement timeouts.
    pub timeouts: u64,
    /// Age of the oldest live lease, zero when none is checked out.
    pub oldest_ms: u64,
}

/// One slot per concurrent lease, reused in constant time. Only snapshots scan them.
#[derive(Default)]
struct Active {
    started: Vec<Option<Instant>>,
    free: Vec<usize>,
}

impl Active {
    fn enter(&mut self) -> usize {
        let now = Some(Instant::now());
        if let Some(slot) = self.free.pop() {
            self.started[slot] = now;
            slot
        } else {
            self.started.push(now);
            self.started.len() - 1
        }
    }

    fn leave(&mut self, slot: usize) {
        self.started[slot] = None;
        self.free.push(slot);
    }
}

/// The future may be cancelled at any await point.
struct Waiting<'a>(&'a AtomicU64);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Shared {
    connector: Connector,
    size: u32,
    wait: Duration,
    statement: Duration,
    /// One permit for every connection that may exist. Waiters are served in
    /// the order in which they came.
    permits: Arc<Semaphore>,
    waiting: AtomicU64,
    timeouts: AtomicU64,
    active: Mutex<Active>,
    /// The one used last is at the back and is taken first, so that the others
    /// can grow old and be closed.
    idle: Mutex<VecDeque<Connection>>,
}

impl Pool {
    /// Reads the certificates. The first query makes the first connection.
    pub fn new(settings: &Settings) -> Result<Self, Error> {
        Self::build(settings, false)
    }

    /// A replica pool. All sessions start and reset to read-only transactions.
    pub fn read_only(settings: &Settings) -> Result<Self, Error> {
        Self::build(settings, true)
    }

    fn build(settings: &Settings, read_only: bool) -> Result<Self, Error> {
        Ok(Self {
            shared: Arc::new(Shared {
                connector: Connector::new(settings, read_only)?,
                size: settings.size,
                wait: settings.wait,
                statement: settings.statement,
                permits: Arc::new(Semaphore::new(settings.size as usize)),
                waiting: AtomicU64::new(0),
                timeouts: AtomicU64::new(0),
                active: Mutex::default(),
                idle: Mutex::default(),
            }),
            observe: None,
        })
    }

    /// Attach an observer to this pool handle, without changing the shared connections.
    pub fn observing(mut self, observer: Option<QueryObserver>) -> Self {
        self.observe = observer;
        self
    }

    /// Current live leases, reusable connections and contention across all pool clones.
    pub fn stats(&self) -> PoolStats {
        let active = self.shared.active();
        let oldest = active.started.iter().flatten().min();
        PoolStats {
            capacity: self.shared.size,
            in_use: active.started.len() - active.free.len(),
            idle: self.shared.idle().iter().filter(|c| c.is_open()).count(),
            waiting: self.shared.waiting.load(Ordering::Relaxed),
            timeouts: self.shared.timeouts.load(Ordering::Relaxed),
            oldest_ms: oldest.map_or(0, |t| t.elapsed().as_millis() as u64),
        }
    }

    /// A connection for this caller alone, until the lease is dropped.
    pub async fn lease(&self) -> Result<Lease, Error> {
        let permits = self.shared.permits.clone();
        let permit = if let Ok(permit) = permits.clone().try_acquire_owned() {
            permit
        } else {
            self.shared.waiting.fetch_add(1, Ordering::Relaxed);
            let _waiting = Waiting(&self.shared.waiting);
            timeout(self.shared.wait, permits.acquire_owned())
                .await
                .map_err(|_| {
                    self.shared.timeouts.fetch_add(1, Ordering::Relaxed);
                    Error::PoolTimeout
                })?
                .expect("the semaphore is never closed")
        };
        let (connection, permit) = match self.shared.take() {
            Some(connection) => (connection, permit),
            None => Shared::connect(&self.shared, permit).await?,
        };
        Ok(Lease {
            shared: self.shared.clone(),
            observe: self.observe.clone(),
            slot: self.shared.active().enter(),
            held: Some((connection, permit)),
            running: false,
            lost: false,
            used_freely: false,
            open: false,
        })
    }

    pub async fn query(&self, sql: &str, params: &[Param]) -> Result<Rows, Error> {
        profile::checkpoint(Checkpoint::Database);
        self.lease().await?.query(sql, params).await
    }

    /// See [`Lease::sql`].
    pub async fn sql(&self, sql: &str, params: &[Param]) -> Result<Rows, Error> {
        profile::checkpoint(Checkpoint::Database);
        self.lease().await?.sql(sql, params).await
    }

    /// Closes connections that nobody needed for five minutes. This happens at
    /// every use too, so only an app without traffic has to call it.
    pub fn close_unused(&self) {
        close_unused(&mut self.shared.idle());
    }

    /// Waits until all leases are back, but not for longer than `limit`. Then
    /// closes the connections. A lease that is asked for later never comes.
    pub async fn close(&self, limit: Duration) {
        let all = self.shared.size;
        if let Ok(Ok(permits)) = timeout(limit, self.shared.permits.acquire_many(all)).await {
            permits.forget();
        }
        self.shared.idle().clear();
    }
}

fn close_unused(idle: &mut VecDeque<Connection>) {
    let now = Instant::now();
    while idle.front().is_some_and(|c| now - c.used > IDLE) {
        idle.pop_front();
    }
}

impl Shared {
    fn active(&self) -> MutexGuard<'_, Active> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn idle(&self) -> MutexGuard<'_, VecDeque<Connection>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) -> Option<Connection> {
        let mut idle = self.idle();
        while let Some(connection) = idle.pop_back() {
            if connection.is_open() {
                return Some(connection);
            }
        }
        None
    }

    /// Makes a connection in a task of its own. When the caller leaves
    /// meanwhile, it is finished and kept. Otherwise callers that never wait
    /// long enough could keep the pool without any connection.
    async fn connect(
        shared: &Arc<Self>,
        permit: OwnedSemaphorePermit,
    ) -> Result<(Connection, OwnedSemaphorePermit), Error> {
        let mut made = Made {
            shared: shared.clone(),
            held: None,
        };
        let work = tokio::spawn(async move {
            let connection = made.shared.connector.connect().await?;
            made.held = Some((connection, permit));
            Ok::<_, Error>(made)
        });
        // It is never aborted, so the only other error is a runtime that ends.
        let mut made = work.await.map_err(|_| Error::Lost)??;
        Ok(made.held.take().expect("it was just made"))
    }

    fn put(&self, mut connection: Connection) {
        connection.used = Instant::now();
        let mut idle = self.idle();
        idle.push_back(connection);
        close_unused(&mut idle);
    }
}

/// A new connection on its way to the caller. If nobody takes it, the pool does.
struct Made {
    shared: Arc<Shared>,
    held: Option<(Connection, OwnedSemaphorePermit)>,
}

impl Drop for Made {
    fn drop(&mut self) {
        if let Some((connection, permit)) = self.held.take() {
            self.shared.put(connection);
            drop(permit);
        }
    }
}

/// One connection of the pool. Dropping it gives the connection back.
pub struct Lease {
    shared: Arc<Shared>,
    observe: Option<QueryObserver>,
    slot: usize,
    /// None only while it is dropped.
    held: Option<(Connection, OwnedSemaphorePermit)>,
    /// True while an answer is awaited. If the lease is dropped then, the
    /// connection is used again only when the statement ends at once.
    running: bool,
    /// An answer said that the connection is lost. It is never used again,
    /// even if it still looks open.
    lost: bool,
    /// The connection may have other settings now.
    used_freely: bool,
    /// Inside a transaction. Dropped like this, it is rolled back before the
    /// connection is given back.
    open: bool,
}

/// How a transaction sees the work of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

/// How a transaction starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Begin {
    pub isolation: Isolation,
    pub read_only: bool,
    /// The server ends the session of a transaction that runs longer.
    pub limit: Duration,
}

impl Begin {
    fn sql(self) -> String {
        let level = match self.isolation {
            Isolation::ReadCommitted => "READ COMMITTED",
            Isolation::RepeatableRead => "REPEATABLE READ",
            Isolation::Serializable => "SERIALIZABLE",
        };
        let access = if self.read_only {
            "READ ONLY"
        } else {
            "READ WRITE"
        };
        let ms = self.limit.as_millis().max(1);
        // Waiting between two statements counts too, so that a transaction
        // that somebody forgot never holds its locks for long.
        format!(
            "BEGIN ISOLATION LEVEL {level}, {access}; \
             SET LOCAL transaction_timeout = {ms}; \
             SET LOCAL idle_in_transaction_session_timeout = {ms}"
        )
    }
}

/// What happens with a savepoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Savepoint {
    Make,
    Release,
    RollBack,
}

impl Lease {
    /// Resolves identifier-only checks in the current transaction without running them.
    pub async fn resolve_columns(&mut self, checks: &[String]) -> Result<(), Error> {
        if !self.open || self.running {
            return Err(Error::Statement);
        }
        let (connection, _) = self.held.as_ref().expect("held until it is dropped");
        let limit = self.shared.statement + GRACE;
        self.running = true;
        let result = timeout(limit, async {
            for check in checks {
                connection.resolve_columns(check).await?;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout)?;
        self.lost = matches!(result, Err(Error::Lost));
        self.running = self.lost;
        result
    }

    /// For statements that somebody wrote by hand. Only those that read or
    /// change rows are possible, because a `BEGIN` or a `SET` would stay on the
    /// connection. What a function can still change, such as `set_config`, is
    /// undone before the next one gets the connection.
    pub async fn sql(&mut self, sql: &str, params: &[Param]) -> Result<Rows, Error> {
        if !is_about_rows(sql) {
            return Err(Error::Statement);
        }
        self.used_freely = true;
        self.query(sql, params).await
    }

    pub async fn query(&mut self, sql: &str, params: &[Param]) -> Result<Rows, Error> {
        let (connection, _) = self.held.as_mut().expect("held until it is dropped");
        if self.running {
            return Err(Error::Lost); // an earlier query was given up halfway
        }
        self.running = true;
        let limit = self.shared.statement + GRACE;
        if let Some(observe) = &self.observe {
            observe(sql);
        }
        let answer = timeout(limit, connection.query(sql, params))
            .await
            .map_err(|_| Error::Timeout)?;
        self.lost = matches!(answer, Err(Error::Lost));
        self.running = self.lost;
        answer
    }

    /// Starts a transaction. Each statement still has its own time limit.
    pub async fn begin(&mut self, how: Begin) -> Result<(), Error> {
        if self.open {
            return Err(Error::Statement);
        }
        self.open = true;
        self.control(&how.sql()).await
    }

    /// Starts a transaction together with its first statement, in one round
    /// trip. When the start fails, the statement ran on its own, so it may only
    /// be one that changes nothing. Its answer is the error of the start then.
    pub async fn begin_and_read(
        &mut self,
        how: Begin,
        sql: &str,
        params: &[Param],
    ) -> (Result<(), Error>, Result<Rows, Error>) {
        let both = |error: Error| (Err(error.clone()), Err(error));
        if self.open || !is_select(sql) {
            return both(Error::Statement);
        }
        let (connection, _) = self.held.as_mut().expect("held until it is dropped");
        if self.running {
            return both(Error::Lost);
        }
        self.open = true;
        self.running = true;
        if let Some(observe) = &self.observe {
            observe(sql);
        }
        let limit = self.shared.statement + GRACE;
        let start = how.sql();
        let Ok((begun, answer)) =
            timeout(limit, connection.batch_and_query(&start, sql, params)).await
        else {
            return both(Error::Timeout);
        };
        self.lost = matches!(begun, Err(Error::Lost)) || matches!(answer, Err(Error::Lost));
        self.running = self.lost;
        match begun {
            Ok(()) => (Ok(()), answer),
            Err(error) => both(error),
        }
    }

    /// Makes the changes of the transaction last. When the connection is lost
    /// on the way, nobody knows if they were made: the answer is `Lost`.
    pub async fn commit(&mut self) -> Result<(), Error> {
        self.end("COMMIT").await
    }

    pub async fn rollback(&mut self) -> Result<(), Error> {
        self.end("ROLLBACK").await
    }

    /// A savepoint has a number. The engine makes the name, never the caller.
    pub async fn savepoint(&mut self, number: u32, step: Savepoint) -> Result<(), Error> {
        if !self.open {
            return Err(Error::Statement);
        }
        let sql = match step {
            Savepoint::Make => format!("SAVEPOINT v{number}"),
            Savepoint::Release => format!("RELEASE SAVEPOINT v{number}"),
            Savepoint::RollBack => format!("ROLLBACK TO SAVEPOINT v{number}"),
        };
        self.control(&sql).await
    }

    async fn end(&mut self, sql: &str) -> Result<(), Error> {
        if !self.open {
            return Err(Error::Statement);
        }
        self.control(sql).await?;
        self.open = false;
        Ok(())
    }

    async fn control(&mut self, sql: &str) -> Result<(), Error> {
        let (connection, _) = self.held.as_mut().expect("held until it is dropped");
        if self.running {
            return Err(Error::Lost);
        }
        self.running = true;
        let limit = self.shared.statement + GRACE;
        let answer = timeout(limit, connection.batch(sql))
            .await
            .map_err(|_| Error::Timeout)?;
        self.lost = matches!(answer, Err(Error::Lost));
        self.running = self.lost;
        answer
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.shared.active().leave(self.slot);
        let Some((connection, permit)) = self.held.take() else {
            return;
        };
        if !connection.is_open() {
            return;
        }
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        if !self.running && !self.used_freely && !self.open {
            self.shared.put(connection);
        } else {
            // The answer is on its way already, nobody waits for this.
            let (shared, open, used_freely) = (self.shared.clone(), self.open, self.used_freely);
            let (running, lost) = (self.running, self.lost);
            runtime.spawn(async move {
                // First the rollback: inside a failed transaction even a reset
                // is refused.
                let end = if open { "ROLLBACK" } else { "" };
                let still_runs = running
                    && (lost
                        || !matches!(
                            timeout(LAST_CHANCE, connection.settle(end)).await,
                            Ok(Ok(()))
                        ));
                if still_runs {
                    // The permit stays until the connection is gone, so that the
                    // server never sees more connections than the pool may have.
                    connection.stop().await;
                    drop(permit);
                    return;
                }
                let clean = async {
                    if open && !running {
                        connection.batch(end).await?;
                    }
                    if used_freely {
                        connection.reset().await?;
                    }
                    Ok::<_, Error>(())
                };
                if let Ok(Ok(())) = timeout(STOP_TIMEOUT, clean).await {
                    shared.put(connection);
                }
                drop(permit);
            });
        }
    }
}

/// Whether the engine wrote it as a SELECT. One written by hand can hide a write.
fn is_select(sql: &str) -> bool {
    sql.starts_with("SELECT ")
}

/// Looks at the first word, after spaces, comments and brackets.
fn is_about_rows(sql: &str) -> bool {
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        if let Some(comment) = rest.strip_prefix("--") {
            rest = comment.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, after)| after);
        } else {
            break;
        }
    }
    let end = rest.find(|c: char| !c.is_ascii_alphabetic());
    let word = &rest[..end.unwrap_or(rest.len())];
    [
        "select", "insert", "update", "delete", "merge", "with", "values", "table", "show",
        "explain",
    ]
    .iter()
    .any(|known| word.eq_ignore_ascii_case(known))
}
