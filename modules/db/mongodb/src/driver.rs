//! `Driver` for one entry. The client is made on the first use, inside the
//! runtime of the module; a limited number of runs and transactions use it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mongodb::{ClientSession, Database};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault};
use v2_db::long_tx::LongTransaction;
use v2_db::model::Catalog;
use v2_db::op::Op;
use v2_sdk::Host;

use crate::fault::fault;
use crate::io::Link;
use crate::prepare::{self, Statement};
use crate::queue::{Locks, Queue, Turn};
use crate::rows::MongoRows;
use crate::settings::Settings;
use crate::tx::{self, MongoTx};

/// What the log says when a write meets a server without transactions.
pub(crate) const STANDALONE: &str = "MongoDB writes need a replica set, and this server is standalone. Start it as a replica set of one node: mongod --replSet rs0, then once: mongosh --eval \"rs.initiate()\"";

fn silent() -> Fault {
    Fault::Unavailable("MongoDB did not answer in time; check host and port".into())
}

pub struct MongoDriver {
    settings: Settings,
    database: OnceLock<Database>,
    permits: Arc<Semaphore>,
    /// [`Driver::referring`].
    referring: OnceLock<Catalog>,
    queue: Arc<Queue>,
    /// Only "yes" is kept: a standalone server may be made a replica set.
    replica: AtomicBool,
    /// Where a long transaction of this entry is said.
    log: Option<(Host, Arc<str>)>,
}

impl MongoDriver {
    pub(crate) fn new(settings: Settings) -> Self {
        let permits = Arc::new(Semaphore::new(settings.pool as usize));
        let queue = Arc::default();
        Self { settings, database: OnceLock::new(), permits, queue, replica: AtomicBool::new(false), log: None, referring: OnceLock::new() }
    }

    pub(crate) fn logged(mut self, host: Host, entry: &str) -> Self {
        self.log = Some((host, entry.into()));
        self
    }

    fn database(&self) -> Result<&Database, Fault> {
        if let Some(found) = self.database.get() {
            return Ok(found);
        }
        let client = crate::client::client(&self.settings).map_err(Fault::Unavailable)?;
        Ok(self.database.get_or_init(|| client.database(&self.settings.database)))
    }

    async fn permit(&self) -> Result<OwnedSemaphorePermit, Fault> {
        let waiting = Arc::clone(&self.permits).acquire_owned();
        match tokio::time::timeout(self.settings.wait, waiting).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(Fault::Unavailable("no free MongoDB connection in time; raise pool".into())),
        }
    }

    async fn replica(&self, db: &Database) -> Result<bool, Fault> {
        if self.replica.load(Ordering::Relaxed) {
            return Ok(true);
        }
        // A dead connection must not hold the permit for ever.
        let asked = tokio::time::timeout(self.settings.wait, db.run_command(prepare::hello()));
        let reply = asked.await.map_err(|_| silent())?.map_err(|e| fault(&e))?;
        let takes = prepare::takes_transactions(&reply);
        self.replica.store(takes, Ordering::Relaxed);
        Ok(takes)
    }

    /// A read outside a transaction. Several commands for one statement see
    /// one snapshot, where the server can.
    async fn alone(
        &self,
        db: &Database,
        limit: Duration,
        statement: &Statement,
        values: &[Datum],
    ) -> Result<MongoRows, Fault> {
        if !statement.writes && statement.has_subqueries() && self.replica(db).await? {
            let mut session = self.session(db).await?;
            let answer = self.execute(db, Some(&mut session), None, limit, statement, values).await?;
            tx::commit(&mut session, self.settings.statement).await?;
            return Ok(answer);
        }
        self.execute(db, None, None, limit, statement, values).await
    }

    async fn session(&self, db: &Database) -> Result<ClientSession, Fault> {
        let mut session = db.client().start_session().await.map_err(|e| fault(&e))?;
        tx::start(&mut session, self.settings.statement).await?;
        Ok(session)
    }

    /// One statement, within its time limit.
    async fn execute(
        &self,
        db: &Database,
        session: Option<&mut ClientSession>,
        turn: Option<Turn<'_>>,
        limit: Duration,
        statement: &Statement,
        values: &[Datum],
    ) -> Result<MongoRows, Fault> {
        let limit = limit.min(self.settings.statement);
        let mut link = Link { db, session, limit, turn };
        match tokio::time::timeout(limit, prepare::execute(&mut link, statement, values)).await {
            Ok(answer) => answer.map_err(|fault| statement.named(fault)),
            Err(_) => Err(Fault::TooSlow),
        }
    }
}

/// Whether the first models of `all` are those of `catalog`.
fn begins_with(all: &Catalog, catalog: &Catalog) -> bool {
    let same = catalog.models.iter().zip(&all.models).all(|(one, of)| one.table == of.table);
    same && all.models.len() >= catalog.models.len()
}

impl Driver for MongoDriver {
    type Prepared = Statement;
    type Rows = MongoRows;
    type Tx = MongoTx;

    fn statement(&self) -> Duration {
        self.settings.statement
    }

    async fn alive(&self) -> Result<(), Fault> {
        let _permit = self.permit().await?;
        let db = self.database()?;
        let asked = tokio::time::timeout(self.settings.wait, db.run_command(mongodb::bson::doc! { "ping": 1 }));
        asked.await.map_err(|_| silent())?.map(drop).map_err(|e| fault(&e))
    }

    fn prepare(&self, catalog: &Catalog, op: &Op) -> Result<Statement, String> {
        // A remove looks also at the models that only point here, when these are
        // the models of the app: a module has its own, under the same numbers.
        let all = self.referring.get().filter(|all| matches!(op, Op::Delete { .. }) && begins_with(all, catalog));
        prepare::prepare(all.unwrap_or(catalog), op)
    }

    fn referring(&self, all: &Catalog) {
        let _ = self.referring.set(all.clone());
    }

    fn runs_alone(&self, op: &Statement) -> bool {
        op.runs_alone()
    }

    async fn once(&self, begin: Begin, op: &Statement, values: &[Datum]) -> Result<MongoRows, Fault> {
        if (begin.writes || op.writes) && !op.runs_alone() {
            return Err(Fault::Broken("a write runs in a transaction: use begin, not once".into()));
        }
        let _permit = self.permit().await?;
        let db = self.database()?;
        self.alone(db, begin.limit, op, values).await
    }

    async fn begin(&self, begin: Begin) -> Result<MongoTx, Fault> {
        let permit = self.permit().await?;
        let db = self.database()?;
        let session = if begin.writes {
            // Refused before anything is written, the key counter included.
            if !self.replica(db).await? {
                return Err(Fault::Unavailable(STANDALONE.into()));
            }
            Some(self.session(db).await?)
        } else {
            None
        };
        let locks = Locks::default();
        let long = self.log.as_ref().filter(|_| session.is_some()).map(|(host, entry)| {
            LongTransaction::begin(self.settings.long_transaction, Arc::clone(entry), *host)
        });
        Ok(MongoTx { session, locks, failed: false, opened: Instant::now(), _permit: permit, _long: long })
    }

    async fn run(&self, tx: &mut MongoTx, op: &Statement, values: &[Datum]) -> Result<MongoRows, Fault> {
        if tx.failed {
            return Err(Fault::Closed);
        }
        if tx.opened.elapsed() > self.settings.transaction {
            tx.failed = true;
            return Err(Fault::TooSlow);
        }
        let db = self.database()?;
        // Set first: a call that is cancelled half way must not be committed.
        tx.failed = true;
        let limit = self.settings.statement;
        let answer = match tx.session.as_mut() {
            Some(session) => {
                // At most half of what is left, so that the wait alone never ends
                // the statement or the transaction.
                let left = self.settings.transaction.saturating_sub(tx.opened.elapsed());
                let cap = self.settings.wait.min(limit / 2).min(left / 2);
                let turn = Turn { queue: &self.queue, locks: &mut tx.locks, cap };
                self.execute(db, Some(session), Some(turn), limit, op, values).await
            }
            None => self.alone(db, limit, op, values).await,
        };
        tx.failed = answer.is_err();
        answer
    }

    async fn run_all(
        &self,
        tx: &mut MongoTx,
        ops: &[(&Statement, &[Datum])],
    ) -> Result<Vec<MongoRows>, (usize, Fault)> {
        let mut out = Vec::with_capacity(ops.len());
        for (index, (op, values)) in ops.iter().enumerate() {
            out.push(self.run(tx, op, values).await.map_err(|fault| (index, fault))?);
        }
        Ok(out)
    }

    async fn commit(&self, mut tx: MongoTx) -> Result<(), Fault> {
        if tx.failed {
            return Err(Fault::Broken("a statement failed in this transaction, so nothing was saved".into()));
        }
        if tx.opened.elapsed() > self.settings.transaction {
            return Err(Fault::TooSlow);
        }
        match tx.session.as_mut() {
            Some(session) => tx::commit(session, self.settings.statement).await,
            None => Ok(()),
        }
    }

    async fn rollback(&self, mut tx: MongoTx) -> Result<(), Fault> {
        match tx.session.as_mut() {
            // The core waits for this before it answers; a drop aborts too.
            Some(session) => tokio::time::timeout(self.settings.wait, session.abort_transaction())
                .await
                .map_err(|_| silent())?
                .map_err(|e| fault(&e)),
            None => Ok(()),
        }
    }
}
