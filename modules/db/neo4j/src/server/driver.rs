//! `Driver` for one entry: prepare, once, begin, run, commit, rollback.

use std::path::Path;
use std::time::Duration;

use neo4rs::{Graph, TransactionConfig};
use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault};
use v2_db::model::Catalog;
use v2_db::op::Op;

use crate::cypher::prepare::{Action, Prepared, Rules, prepare};
use crate::run::counter::Counters;
use crate::run::rows::NeoRows;
use crate::server::connect::graph;
use crate::server::fault::fault;
use crate::server::settings::Settings;
use crate::server::tx::NeoTx;

/// More time for an answer than a transaction may take, so the server answers first.
const GRACE: Duration = Duration::from_secs(5);

/// The most connections of the key counter: its transactions are short, and the
/// counter node of a table lets only one of them work at a time.
const COUNTER_CONNECTIONS: u32 = 4;

/// The Neo4j driver of one `[db]` entry, with its own pool.
pub struct NeoDriver {
    graph: Graph,
    counters: Counters,
    wait: Duration,
    statement: Duration,
    transaction: Duration,
}

impl NeoDriver {
    /// # Errors
    /// The client refuses the settings.
    pub fn new(settings: &Settings) -> Result<Self, String> {
        let response = settings.transaction.max(settings.statement) + GRACE;
        let counters = graph(settings, settings.pool.min(COUNTER_CONNECTIONS), response)?;
        Ok(Self {
            graph: graph(settings, settings.pool, response)?,
            counters: Counters::new(counters, settings.wait + settings.statement),
            wait: settings.wait,
            statement: settings.statement,
            transaction: settings.transaction,
        })
    }

    /// The driver of one entry, from its pairs.
    ///
    /// # Errors
    /// The entry is wrong.
    pub fn open(entry: &str, pairs: &[(String, String)], folder: &Path) -> Result<Self, String> {
        Self::new(&Settings::parse(entry, pairs, folder)?)
    }
}

impl Driver for NeoDriver {
    type Prepared = Prepared;
    type Rows = NeoRows;
    type Tx = NeoTx;

    fn statement(&self) -> Duration {
        self.statement
    }

    async fn alive(&self) -> Result<(), Fault> {
        let answer = tokio::time::timeout(self.wait + self.statement, async {
            let mut stream = self.graph.execute_read(neo4rs::query("RETURN 1")).await?;
            while stream.next().await?.is_some() {}
            Ok::<_, neo4rs::Error>(())
        })
        .await;
        match answer {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(fault(&error, &Rules::default())),
            Err(_) => Err(Fault::TooSlow),
        }
    }

    fn prepare(&self, catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
        prepare(catalog, op)
    }

    /// One read in its own autocommit transaction, in one trip.
    async fn once(&self, begin: Begin, op: &Prepared, values: &[Datum]) -> Result<NeoRows, Fault> {
        let (false, Action::Read(stmt)) = (begin.writes, &op.action) else {
            return Err(Fault::Broken("only a read runs without a transaction: use begin".into()));
        };
        let limit = begin.limit.min(self.statement);
        let millis = i64::try_from(limit.as_millis()).unwrap_or(i64::MAX).max(1);
        let query = stmt.query(values)?.extra("tx_timeout", millis);
        // The client runs a read again after a passing error; this limit ends that too.
        let answer = tokio::time::timeout(self.wait + limit, async {
            let mut stream = self.graph.execute_read(query).await?;
            let mut rows = Vec::new();
            while let Some(row) = stream.next().await? {
                rows.push(row);
            }
            Ok::<_, neo4rs::Error>(rows)
        })
        .await;
        match answer {
            Ok(Ok(rows)) => Ok(NeoRows::new(rows, stmt)),
            Ok(Err(error)) => Err(fault(&error, &op.rules)),
            Err(_) => Err(Fault::TooSlow),
        }
    }

    async fn begin(&self, begin: Begin) -> Result<NeoTx, Fault> {
        let config = TransactionConfig::default().with_tx_timeout(self.transaction);
        let started = tokio::time::timeout(self.wait + GRACE, self.graph.start_txn_with_config(config)).await;
        match started {
            Ok(Ok(txn)) => Ok(NeoTx::new(txn, begin.writes, begin.limit.min(self.statement))),
            // Nothing ran yet, so whatever failed here, the database is not there for now.
            Ok(Err(error)) => Err(match fault(&error, &Rules::default()) {
                Fault::Broken(text) => Fault::Unavailable(text),
                other => other,
            }),
            Err(_) => Err(Fault::Unavailable("no connection in time".into())),
        }
    }

    async fn run(&self, tx: &mut NeoTx, op: &Prepared, values: &[Datum]) -> Result<NeoRows, Fault> {
        // The client opens every transaction for writing, so a read one is kept here.
        if op.action.writes() && !tx.writes {
            return Err(Fault::Broken("a write or a lock in a read transaction".into()));
        }
        tx.enter(&op.rules)?;
        let answer = crate::run::action(tx, &self.counters, &op.action, values).await;
        if answer.is_ok() {
            tx.leave();
        }
        answer
    }

    async fn run_all(
        &self,
        tx: &mut NeoTx,
        ops: &[(&Prepared, &[Datum])],
    ) -> Result<Vec<NeoRows>, (usize, Fault)> {
        let mut answers = Vec::with_capacity(ops.len());
        for (index, (op, values)) in ops.iter().enumerate() {
            answers.push(self.run(tx, op, values).await.map_err(|fault| (index, fault))?);
        }
        Ok(answers)
    }

    async fn commit(&self, tx: NeoTx) -> Result<(), Fault> {
        tx.commit().await
    }

    async fn rollback(&self, tx: NeoTx) -> Result<(), Fault> {
        tx.rollback().await
    }
}
