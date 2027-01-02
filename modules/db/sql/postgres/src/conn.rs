//! One connection, used by one request at a time. It keeps the prepared
//! statements it made, so a repeated statement is prepared once.

use std::hash::{BuildHasher as _, RandomState};
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use futures_util::future::join;
use lru::LruCache;
use tokio::task::JoinHandle;
use tokio_postgres::{CancelToken, Client, Statement};
use tokio_postgres_rustls::MakeRustlsConnect;
use v2_db::datum::Datum;
use v2_db::driver::Fault;

use crate::bind::wire;
use crate::error::fault;
use crate::rows::PgRows;

/// Prepared statements that one connection keeps.
const STATEMENTS: NonZeroUsize = NonZeroUsize::new(256).unwrap();
/// How long a cancel request may take before the connection is dropped.
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Conn {
    client: Client,
    cancel: CancelToken,
    tls: MakeRustlsConnect,
    driver: JoinHandle<()>,
    statements: LruCache<Box<str>, Statement>,
    /// After this the pool does not use it again.
    until: Instant,
}

impl Conn {
    pub(crate) fn new(client: Client, driver: JoinHandle<()>, tls: MakeRustlsConnect) -> Self {
        Self {
            // The random keys of a new hasher: a number without another crate.
            until: Instant::now() + crate::pool::life(RandomState::new().hash_one(0_u8)),
            cancel: client.cancel_token(),
            client,
            tls,
            driver,
            statements: LruCache::new(STATEMENTS),
        }
    }

    #[cfg(test)]
    pub(crate) fn end_at(&mut self, until: Instant) {
        self.until = until;
    }

    pub(crate) fn past_life(&self) -> bool {
        Instant::now() >= self.until
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.client.is_closed()
    }

    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// The prepared statement for `sql`, made once per connection.
    pub(crate) async fn prepare(&mut self, sql: &str) -> Result<Statement, Fault> {
        if let Some(statement) = self.statements.get(sql) {
            return Ok(statement.clone());
        }
        let statement = self.client.prepare(sql).await.map_err(|e| fault(&e))?;
        self.statements.put(sql.into(), statement.clone());
        Ok(statement)
    }

    /// One statement with its values. A plan that changed since its preparation
    /// is prepared again once; the server says so before it runs anything.
    pub(crate) async fn run(&mut self, sql: &str, values: &[Datum]) -> Result<PgRows, Fault> {
        let known = self.knows(sql);
        let statement = self.prepare(sql).await?;
        match exec(&self.client, &statement, values).await {
            Err(fault) if known && stale(&fault) => {
                self.forget(sql);
                let again = match self.prepare(sql).await {
                    Ok(statement) => exec(&self.client, &statement, values).await,
                    Err(fault) => Err(fault),
                };
                match again {
                    // Inside a transaction the first fault ended it. Nothing of it stays, and
                    // the statement is forgotten, so the whole transaction can run again.
                    Err(Fault::Broken(message)) if message.starts_with(crate::error::AFTER_FAILED) => {
                        Err(Fault::Contended("a plan does not fit its table any more".into()))
                    }
                    answer => answer,
                }
            }
            answer => answer,
        }
    }

    /// Whether `sql` was prepared on this connection before.
    pub(crate) fn knows(&self, sql: &str) -> bool {
        self.statements.contains(sql)
    }

    pub(crate) fn forget(&mut self, sql: &str) {
        self.statements.pop(sql);
    }

    /// `control` and right behind it the statement, sent without waiting in
    /// between. The server runs them in this order, and it runs the statement
    /// even when `control` failed; so both answers come back.
    pub(crate) async fn control_and_run(
        &mut self,
        control: &str,
        sql: &str,
        values: &[Datum],
    ) -> (Result<(), Fault>, Result<PgRows, Fault>) {
        let statement = self.prepare(sql).await;
        let Self { client, .. } = self;
        let first = async { client.batch_execute(control).await.map_err(|e| fault(&e)) };
        match statement {
            Err(error) => (first.await, Err(error)),
            Ok(statement) => join(first, exec(client, &statement, values)).await,
        }
    }

    /// Runs statements that take no values, such as `ROLLBACK`.
    pub(crate) async fn batch(&self, sql: &str) -> Result<(), Fault> {
        self.client.batch_execute(sql).await.map_err(|e| fault(&e))
    }

    /// Undoes what a request can leave behind for the next one: settings, another
    /// role, and session locks. Prepared statements stay.
    pub(crate) async fn reset(&self) -> Result<(), Fault> {
        self.batch("RESET ALL; SET SESSION AUTHORIZATION DEFAULT; SELECT pg_advisory_unlock_all()")
            .await
    }

    /// A close that waits for the whole of its time limit, as on a lost network.
    #[cfg(test)]
    pub(crate) fn never_ends(&mut self) {
        self.driver = tokio::spawn(std::future::pending());
    }

    /// Stops what still runs and closes the connection. It is never used again,
    /// so a late cancel request cannot hit the query of somebody else.
    pub(crate) async fn stop(self) {
        let Self {
            client,
            cancel,
            tls,
            mut driver,
            statements,
            until: _,
        } = self;
        let _ = tokio::time::timeout(STOP_TIMEOUT, cancel.cancel_query(tls)).await;
        drop((statements, client));
        if tokio::time::timeout(STOP_TIMEOUT, &mut driver).await.is_err() {
            driver.abort();
        }
    }
}

/// The plan of a prepared statement does not fit the tables any more, or the
/// statement is gone. The server says so before it runs anything.
pub(crate) fn stale(fault: &Fault) -> bool {
    matches!(fault, Fault::Broken(message) if message.starts_with("26000") || message.starts_with("0A000"))
}

/// Binds the values to the types of the statement and runs it.
pub(crate) async fn exec(
    client: &Client,
    statement: &Statement,
    values: &[Datum],
) -> Result<PgRows, Fault> {
    let types = statement.params();
    if types.len() != values.len() {
        return Err(Fault::Broken(format!(
            "the statement has {} places, but {} values were given",
            types.len(),
            values.len()
        )));
    }
    let mut wires = Vec::with_capacity(values.len());
    for (datum, ty) in values.iter().zip(types) {
        wires.push(wire(datum, ty).map_err(Fault::Form)?);
    }
    let stream = client.query_raw(statement, wires).await.map_err(|e| fault(&e))?;
    let mut stream = std::pin::pin!(stream);
    let mut rows = Vec::new();
    while let Some(row) = stream.try_next().await.map_err(|e| fault(&e))? {
        rows.push(row);
    }
    let affected = stream.rows_affected().unwrap_or(0);
    Ok(PgRows::new(rows, affected))
}
