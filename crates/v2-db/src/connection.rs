use std::num::NonZeroUsize;
use std::time::Duration;

use futures_util::TryStreamExt;
use futures_util::future::join;
use lru::LruCache;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use tokio_postgres::{CancelToken, Client, Statement};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::bind::{Param, bind};
use crate::{Error, Rows};

/// Prepared statements that one connection keeps.
const STATEMENTS: NonZeroUsize = NonZeroUsize::new(256).unwrap();
/// How long a cancel request may take, and then the end of the connection.
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// One connection, used by one query at a time.
pub(crate) struct Connection {
    client: Client,
    cancel: CancelToken,
    tls: MakeRustlsConnect,
    driver: JoinHandle<()>,
    statements: LruCache<Box<str>, Statement>,
    /// When it was given back.
    pub(crate) used: Instant,
}

impl Connection {
    pub(crate) fn new(client: Client, driver: JoinHandle<()>, tls: MakeRustlsConnect) -> Self {
        Self {
            cancel: client.cancel_token(),
            client,
            tls,
            driver,
            statements: LruCache::new(STATEMENTS),
            used: Instant::now(),
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.client.is_closed()
    }

    pub(crate) async fn query(&mut self, sql: &str, params: &[Param]) -> Result<Rows, Error> {
        let known = self.statements.contains(sql);
        let answer = run(&self.client, &mut self.statements, sql, params).await;
        match &answer {
            // A table changed since the statement was prepared. PostgreSQL says
            // so before it runs anything, so a second try is safe.
            Err(Error::Refused { code, message, .. })
                if known
                    && (code == "26000"
                        || (code == "0A000" && message.contains("cached plan"))) =>
            {
                self.statements.pop(sql);
                run(&self.client, &mut self.statements, sql, params).await
            }
            _ => answer,
        }
    }

    /// Sends `control` and right behind it the statement, without waiting in
    /// between. The server runs them in this order, but it runs the statement
    /// also when `control` failed.
    pub(crate) async fn batch_and_query(
        &mut self,
        control: &str,
        sql: &str,
        params: &[Param],
    ) -> (Result<(), Error>, Result<Rows, Error>) {
        let Self {
            client, statements, ..
        } = self;
        let first = async { Ok(client.batch_execute(control).await?) };
        // `join` starts the first one first, and that puts it on the way.
        let (done, answer) = join(first, run(client, statements, sql, params)).await;
        if answer.is_err() {
            statements.pop(sql);
        }
        (done, answer)
    }

    /// Runs statements that the engine wrote and that take no values, such as
    /// `BEGIN` or `SAVEPOINT v1`.
    pub(crate) async fn batch(&self, sql: &str) -> Result<(), Error> {
        Ok(self.client.batch_execute(sql).await?)
    }

    /// Resolves names with current server catalogs and holds the resulting relation locks.
    pub(crate) async fn resolve_columns(&self, sql: &str) -> Result<(), Error> {
        self.client.prepare(sql).await?;
        Ok(())
    }

    /// Undoes what a statement can leave behind for the next user: settings,
    /// another role, and locks that belong to the session. Prepared statements
    /// stay, which is why this is not `DISCARD ALL`.
    pub(crate) async fn reset(&self) -> Result<(), Error> {
        let all = "SET SESSION AUTHORIZATION DEFAULT; RESET ALL; SELECT pg_advisory_unlock_all()";
        Ok(self.client.batch_execute(all).await?)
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
            ..
        } = self;
        let _ = timeout(STOP_TIMEOUT, cancel.cancel_query(tls)).await;
        drop((statements, client));
        if timeout(STOP_TIMEOUT, &mut driver).await.is_err() {
            driver.abort();
        }
    }
}

async fn run(
    client: &Client,
    statements: &mut LruCache<Box<str>, Statement>,
    sql: &str,
    params: &[Param],
) -> Result<Rows, Error> {
    let statement = prepare(client, statements, sql).await?;
    let wires = bind(params, statement.params())?;
    let stream = client.query_raw(&statement, wires).await?;
    let mut stream = std::pin::pin!(stream);
    let mut rows = Vec::new();
    while let Some(row) = stream.try_next().await? {
        rows.push(row);
    }
    Ok(Rows::new(rows, stream.rows_affected().unwrap_or(0)))
}

/// Prepares each statement once. The one that was not used for the longest
/// time goes first, and dropping it removes it on the server.
async fn prepare(
    client: &Client,
    statements: &mut LruCache<Box<str>, Statement>,
    sql: &str,
) -> Result<Statement, Error> {
    if let Some(statement) = statements.get(sql) {
        return Ok(statement.clone());
    }
    let statement = client.prepare(sql).await?;
    statements.put(sql.into(), statement.clone());
    Ok(statement)
}
