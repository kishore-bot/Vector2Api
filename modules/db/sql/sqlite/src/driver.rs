//! `Driver` for one entry of SQLite. Reads run on the reader connections, writes on
//! the one writer. A statement runs on the connection's own thread, never on the
//! async runtime, and stops at the statement limit.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault};
use v2_db::model::Catalog;
use v2_db::op::Op;

use crate::lane::{Lane, Schema};
use crate::prepare::Prepared;
use crate::rows::SqliteRows;
use crate::run;
use crate::settings::{Config, Target};
use crate::tx::{SqliteTx, flatten};

/// The SQLite driver of one `[db]` entry.
pub struct SqliteDriver {
    writer: Arc<Lane>,
    readers: Arc<Lane>,
    statement: Duration,
    /// The tables of a memory database: it is empty at every start, and only this
    /// process can fill it. `None` for a file, which `vector2 db` makes.
    schema: Option<Arc<Schema>>,
}

impl SqliteDriver {
    /// The driver of one entry. It opens no file: a connection opens at its first use.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        let schema = matches!(config.target, Target::Memory).then(Arc::<Schema>::default);
        let mut writer = Lane::new(config.target.clone(), false, 1, config.wait);
        if let Some(schema) = &schema {
            writer = writer.with_schema(Arc::clone(schema));
        }
        let writer = Arc::new(writer);
        // One memory database is one connection: reads and writes share it.
        let readers = match config.target {
            Target::Memory => Arc::clone(&writer),
            Target::File(_) => Arc::new(Lane::new(config.target.clone(), true, config.readers, config.wait)),
        };
        Self { writer, readers, statement: config.statement, schema }
    }

    /// The lane of the writer, for the `db` command.
    pub(crate) fn writer(&self) -> &Arc<Lane> {
        &self.writer
    }

    /// The statement limit: the smaller of the transaction's and the entry's.
    fn limit(&self, asked: Duration) -> Duration {
        if asked.is_zero() { self.statement } else { asked.min(self.statement) }
    }
}

impl Driver for SqliteDriver {
    type Prepared = Prepared;
    type Rows = SqliteRows;
    type Tx = SqliteTx;

    fn browses(&self) -> bool {
        self.schema.is_none()
    }

    fn statement(&self) -> Duration {
        self.statement
    }

    fn one_writer(&self) -> bool {
        true
    }

    /// `PRAGMA schema_version` reads the header of the file; `SELECT 1` would not
    /// touch the file at all.
    async fn alive(&self) -> Result<(), Fault> {
        let lease = self.readers.lease().await?;
        let limit = self.statement;
        let answer = lease
            .worker()
            .call(move |conn| {
                conn.arm(limit);
                let out = conn
                    .db
                    .query_row("PRAGMA schema_version", [], |_| Ok(()))
                    .map_err(|error| Fault::Unavailable(error.to_string()));
                conn.disarm();
                out
            })
            .await;
        flatten(answer)
    }

    /// A memory database gets the tables of every owner: of the app and of modules.
    fn joined(&self, catalog: &Catalog) -> Result<(), String> {
        let Some(schema) = &self.schema else {
            return Ok(());
        };
        let made = v2_sql::create(catalog, &v2_sql::Sqlite)?;
        schema.add(made.iter().map(|statement| format!("{};\n", statement.sql)));
        Ok(())
    }

    fn prepare(&self, catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
        // A driver that was not joined first (a caller that only prepares).
        let empty = self.schema.as_ref().is_some_and(|schema| schema.len.load(Ordering::Acquire) == 0);
        if empty {
            self.joined(catalog)?;
        }
        crate::prepare::prepare(catalog, op)
    }

    async fn once(&self, begin: Begin, op: &Prepared, values: &[Datum]) -> Result<SqliteRows, Fault> {
        if begin.writes {
            return Err(Fault::Broken("a write runs in a transaction: use begin, not once".into()));
        }
        let lease = self.readers.lease().await?;
        let (plan, values) = (Arc::clone(&op.0), values.to_vec());
        let limit = self.limit(begin.limit);
        let answer = lease
            .worker()
            .call(move |conn| {
                conn.arm(limit);
                let out = run::run(&conn.db, &plan, &values);
                conn.disarm();
                out
            })
            .await;
        flatten(answer)
    }

    async fn begin(&self, begin: Begin) -> Result<SqliteTx, Fault> {
        let lane = if begin.writes { &self.writer } else { &self.readers };
        let lease = lane.lease().await?;
        // IMMEDIATE takes the write lock now: a busy writer is seen here, not in the middle.
        let verb = if begin.writes { "BEGIN IMMEDIATE" } else { "BEGIN DEFERRED" };
        let mut tx = SqliteTx::new(lease, self.limit(begin.limit));
        tx.begin(verb).await?;
        Ok(tx)
    }

    async fn run(&self, tx: &mut SqliteTx, op: &Prepared, values: &[Datum]) -> Result<SqliteRows, Fault> {
        tx.run(op, values).await
    }

    async fn run_all(
        &self,
        tx: &mut SqliteTx,
        ops: &[(&Prepared, &[Datum])],
    ) -> Result<Vec<SqliteRows>, (usize, Fault)> {
        tx.run_all(ops).await
    }

    async fn commit(&self, tx: SqliteTx) -> Result<(), Fault> {
        tx.commit().await
    }

    async fn rollback(&self, tx: SqliteTx) -> Result<(), Fault> {
        tx.rollback().await
    }
}
