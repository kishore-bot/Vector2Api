//! What a database module gives.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::datum::Datum;
use crate::model::Catalog;
use crate::op::Op;

/// Why a statement gave no result. The text is for the log, never for the client.
#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// No free connection in time, or the server is away. The client gets 503.
    Unavailable(String),
    /// A deadlock, a lock that took too long or a lost race. The whole
    /// transaction may be run again.
    Contended(String),
    /// A value that must be unique is there already. The name of the rule.
    Taken {
        rule: String,
    },
    /// A row that a value points to is not there, or belongs to another tenant.
    /// The name of the written field.
    Missing {
        field: String,
    },
    /// Other rows still point to this one.
    InUse {
        rule: String,
    },
    /// The statement took longer than its limit.
    TooSlow,
    /// The row does not have the form of the model.
    Form(String),
    /// A rule of a column or of the table said no, and the database names it.
    /// The client gets what `Form` gives, and the field.
    Column {
        /// The rule name of the answer: `required`, `check`, `range`, ...
        rule: &'static str,
        /// The name of the column or of the constraint.
        name: String,
        /// The text of the database, for the log.
        text: String,
    },
    /// The transaction is over. It takes no more statements.
    Closed,
    Broken(String),
}

/// The result of one [`Op`]. Columns are in the order that the `Op` names them.
pub trait Rows: Send {
    /// Rows that came back, or that were changed when nothing comes back.
    fn count(&self) -> u64;
    /// Rows that came back.
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// # Errors
    /// The value does not have the form of the column.
    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault>;
    /// Writes the value as JSON straight from the bytes of the database.
    ///
    /// # Errors
    /// The value does not have the form of the column.
    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault>;

    /// Whether the text of a JSON column comes back with the bytes that were
    /// stored. Then an answer copies it; else the core writes it again, because
    /// the database may change its spaces and the order of the names.
    fn keeps_documents(&self) -> bool {
        false
    }
}

/// What a transaction may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Begin {
    pub writes: bool,
    /// For every statement in it.
    pub limit: Duration,
}

pub type ReplicaWatch = Pin<Box<dyn Future<Output = ()> + 'static>>;

/// What the compiler has to know of a database.
#[derive(Clone, Copy, Debug, Default)]
pub struct Habits {
    /// [`Driver::locks_while_reading`].
    pub one_lock: bool,
    /// [`Driver::loose_links`].
    pub loose_links: bool,
}

impl Habits {
    pub fn of<D: Driver>(driver: &D) -> Self {
        Self { one_lock: driver.locks_while_reading(), loose_links: driver.loose_links() }
    }
}

pub trait Driver: Send + Sync + 'static {
    /// An [`Op`] made ready: a text, a filter, the kinds of its values.
    type Prepared: Send + Sync + 'static;
    type Rows: Rows;
    /// One connection with an open transaction. Dropping it rolls back.
    type Tx: Send;

    /// True for a statement that changes rows one by one, each at once and for
    /// good, so that it needs no transaction of its own: a `take` of MongoDB.
    /// Such a statement comes to `once` with `writes` true.
    fn runs_alone(&self, _op: &Self::Prepared) -> bool {
        false
    }

    /// Whether `vector2 db rows` may read here: a `begin` without writes is then
    /// a transaction in which the database itself refuses a write.
    fn browses(&self) -> bool {
        false
    }

    /// Whether a request must bind its tenant inside its database transaction.
    fn tenant_scoped(&self) -> bool {
        false
    }

    fn bind_tenant(&self, _tx: &mut Self::Tx, _tenant: &Datum) -> impl Future<Output = Result<(), Fault>> + Send {
        std::future::ready(Ok(()))
    }

    /// The longest one statement may take: `statement_timeout` of the entry. It is
    /// the limit of every [`Begin`], and as long the cache waits for a commit whose
    /// end nobody knows.
    fn statement(&self) -> Duration;

    /// True when a second write transaction waits until the first one ends, so a
    /// handler must not open one while its caller holds one.
    fn one_writer(&self) -> bool {
        false
    }

    /// Runs at startup, once for each catalog that joins the database (the app, then
    /// each module that keeps tables in it), before its statements are prepared.
    ///
    /// # Errors
    /// This database cannot make the tables. The text says what to change.
    fn joined(&self, _catalog: &Catalog) -> Result<(), String> {
        Ok(())
    }

    /// The catalog of the app and behind its models those that no `@db` function
    /// uses but that point to one that does. For a database without links of its
    /// own, whose remove must look there too. No table is made for them.
    fn referring(&self, _all: &Catalog) {}

    /// One trip on a connection of the request pool, that reads no schema and
    /// changes nothing: whether the database answers now (`db.alive/1`).
    fn alive(&self) -> impl Future<Output = Result<(), Fault>> + Send;

    /// True when one statement can lock rows and read them, and after a wait
    /// reads their newest version and checks its `WHERE` again: PostgreSQL and
    /// MySQL at READ COMMITTED.
    fn locks_while_reading(&self) -> bool {
        false
    }

    /// True when a link of text may point to a key that differs in the spaces at its
    /// end: MySQL. The engine then looks for the exact key itself.
    fn loose_links(&self) -> bool {
        false
    }

    /// Runs at startup, without a connection.
    ///
    /// # Errors
    /// This database cannot do it. The text says what to write instead.
    fn prepare(&self, catalog: &Catalog, op: &Op) -> Result<Self::Prepared, String>;

    /// One statement on its own, with `begin.writes` false for a read.
    fn once(
        &self,
        begin: Begin,
        op: &Self::Prepared,
        values: &[Datum],
    ) -> impl Future<Output = Result<Self::Rows, Fault>> + Send;

    fn begin(&self, begin: Begin) -> impl Future<Output = Result<Self::Tx, Fault>> + Send;

    /// A writing transaction that holds the lock `key` until it ends, for `lock=`.
    /// A database with one writer needs no lock: the transaction is alone. Another
    /// one must take it with its first statement, or it does not give the services
    /// of `lock=`.
    fn begin_locked(&self, begin: Begin, _key: i64) -> impl Future<Output = Result<Self::Tx, Fault>> + Send {
        async move {
            if !self.one_writer() {
                return Err(Fault::Broken("this database has no lock that ends with a transaction".into()));
            }
            self.begin(Begin { writes: true, ..begin }).await
        }
    }

    /// Set when the transaction of [`Driver::begin_locked`] commits without
    /// waiting for the disk and has sent something: then nobody hears how it ended,
    /// commit or rollback, before a [`Driver::flush`] that gives this same number.
    fn early(&self, _tx: &Self::Tx) -> Option<u64> {
        None
    }

    /// Returns when everything that was committed before this call is on the disk
    /// (and on the synchronous replicas, as the connection asks for). The number
    /// says which life of the server did it: after a restart it is another one.
    fn flush(&self) -> impl Future<Output = Result<u64, Fault>> + Send {
        std::future::ready(Ok(0))
    }

    /// Once: a line for the log, when a start of `lock=` found something to say.
    fn note(&self) -> Option<String> {
        None
    }

    /// Takes the standby monitor once, for the module's tracked background work.
    fn replica_watch(&self) -> Option<ReplicaWatch> {
        None
    }

    /// A single read explicitly allowed on a replica.
    fn once_replica(
        &self, begin: Begin, op: &Self::Prepared, values: &[Datum],
    ) -> impl Future<Output = Result<Self::Rows, Fault>> + Send {
        self.once(begin, op, values)
    }

    /// Several reads compiled into one statement, explicitly allowed on a replica.
    fn together_replica(
        &self, begin: Begin, op: &Self::Prepared, values: &[Datum],
    ) -> impl Future<Output = Result<Vec<Self::Rows>, Fault>> + Send {
        self.run_together(begin, op, values)
    }

    /// One replica connection for every trip of a read-only plan.
    fn begin_replica(&self) -> impl Future<Output = Option<Self::Tx>> + Send {
        std::future::ready(None)
    }

    /// Client-side limit of a complete standby attempt before primary fallback.
    fn replica_timeout(&self) -> Duration {
        self.statement().min(Duration::from_secs(1))
    }

    /// Marks a replica used by a failed attempt unavailable until its next sample.
    fn failed_replica(&self, _tx: &Self::Tx) {}

    /// The statements of `ops`, which only read rows and count and share one
    /// numbering of their values, as ONE statement. None when this database has
    /// no such form; then they are sent one by one.
    fn prepare_together(&self, _catalog: &Catalog, _ops: &[Op]) -> Option<Self::Prepared> {
        None
    }

    /// Runs what [`Driver::prepare_together`] made, on its own: the rows of each
    /// statement, in their order.
    fn run_together(
        &self,
        _begin: Begin,
        _op: &Self::Prepared,
        _values: &[Datum],
    ) -> impl Future<Output = Result<Vec<Self::Rows>, Fault>> + Send {
        std::future::ready(Err(Fault::Broken("this database runs its statements one by one".into())))
    }

    /// The rows of each statement out of the one answer of what
    /// [`Driver::prepare_together`] made, when [`Driver::run_all`] ran it behind
    /// the writes of a transaction.
    ///
    /// # Errors
    /// The answer does not have the form of that statement.
    fn split_together(&self, _op: &Self::Prepared, _rows: Self::Rows) -> Result<Vec<Self::Rows>, Fault> {
        Err(Fault::Broken("this database runs its statements one by one".into()))
    }

    /// What several reads of a plan run on, when nothing is written or locked.
    /// A database whose statements have their time limit without a transaction
    /// may give a connection that sends no `BEGIN` and no `COMMIT`.
    fn begin_reads(&self, begin: Begin) -> impl Future<Output = Result<Self::Tx, Fault>> + Send {
        self.begin(begin)
    }

    fn run(
        &self,
        tx: &mut Self::Tx,
        op: &Self::Prepared,
        values: &[Datum],
    ) -> impl Future<Output = Result<Self::Rows, Fault>> + Send;

    /// Several statements that do not need each other's results, in this order,
    /// with as few trips as the database allows. Stops at the first fault, and says
    /// which statement had it (its place in `ops`).
    fn run_all(
        &self,
        tx: &mut Self::Tx,
        ops: &[(&Self::Prepared, &[Datum])],
    ) -> impl Future<Output = Result<Vec<Self::Rows>, (usize, Fault)>> + Send;

    /// `Ok` only when the database has really stored it. After a failed statement
    /// a server may answer COMMIT with a rollback: that is a fault.
    fn commit(&self, tx: Self::Tx) -> impl Future<Output = Result<(), Fault>> + Send;

    fn rollback(&self, tx: Self::Tx) -> impl Future<Output = Result<(), Fault>> + Send;
}
