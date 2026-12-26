//! One connection, used by one request or transaction at a time. Every statement
//! has a limit: past it the connection is killed on the server, and so is one that
//! is dropped while a statement runs (the client went away). A connection with an
//! open transaction or in an unknown state is closed when it is dropped, never
//! given back to the pool.

use std::time::Duration;

use mysql_async::prelude::Queryable;
use mysql_async::{Opts, Row, Value};
use tokio::runtime::Handle;
use tokio::time::timeout;
use v2_db::driver::Fault;
use v2_db::model::Kind;

use crate::fault::from_error;
use crate::value;

/// How long the kill and the close of a connection may take.
const STOP: Duration = Duration::from_secs(5);

/// The answer of one statement: its rows, the rows it changed (found rows, as the
/// client flag asks), and the first number that it generated.
pub struct Answer {
    pub rows: Vec<Row>,
    pub affected: u64,
    pub last_id: u64,
}

pub struct Conn {
    /// `None` only after `close` or while it is dropped.
    inner: Option<mysql_async::Conn>,
    /// To open a second connection that kills a slow statement.
    opts: Opts,
    /// Where a drop can close the connection.
    runtime: Handle,
    /// The limit of each statement on this connection.
    limit: Duration,
    /// A statement was sent and its answer was not seen yet.
    running: bool,
    /// Nothing more may be sent: the connection is gone or out of step.
    lost: bool,
    /// A transaction is open on the server.
    open: bool,
}

impl Conn {
    /// Call it inside the runtime that runs the statements.
    pub(crate) fn new(inner: mysql_async::Conn, opts: Opts, limit: Duration) -> Self {
        Self {
            inner: Some(inner),
            opts,
            runtime: Handle::current(),
            limit,
            running: false,
            lost: false,
            open: false,
        }
    }

    /// The limit of every statement from now on.
    pub fn set_limit(&mut self, limit: Duration) {
        self.limit = limit;
    }

    /// Makes the limit shorter, never longer. Answers the limit that holds now.
    pub fn cap_limit(&mut self, limit: Duration) -> Duration {
        self.limit = self.limit.min(limit);
        self.limit
    }

    /// False when nothing more may be sent on this connection.
    #[must_use]
    pub fn usable(&self) -> bool {
        !self.running && !self.lost
    }

    /// The connection cannot be trusted any more: it is closed when dropped.
    pub fn poison(&mut self) {
        self.lost = true;
    }

    /// Marks the statement as running until its answer is seen. A future that is
    /// dropped half way leaves the mark.
    fn send(&mut self) -> Result<&mut mysql_async::Conn, Fault> {
        if !self.usable() {
            return Err(Fault::Broken("the connection was left in the middle of a statement".into()));
        }
        self.running = true;
        self.inner.as_mut().ok_or(Fault::Closed)
    }

    /// One statement with no values, such as `COMMIT`.
    ///
    /// # Errors
    /// The server refuses it, or it runs past its limit.
    pub async fn batch(&mut self, sql: &str) -> Result<(), Fault> {
        let limit = self.limit;
        let answer = timeout(limit, self.send()?.query_drop(sql)).await;
        match answer {
            Ok(answer) => {
                self.running = false;
                answer.map_err(|error| from_error(&error))
            }
            Err(_) => Err(self.too_slow()),
        }
    }

    /// Starts a transaction.
    ///
    /// # Errors
    /// The server does not start it. The connection is then closed.
    pub async fn start(&mut self, writes: bool) -> Result<(), Fault> {
        self.open = true;
        self.batch(if writes {
            "START TRANSACTION READ WRITE"
        } else {
            "START TRANSACTION READ ONLY"
        })
        .await
    }

    /// `COMMIT` or `ROLLBACK`. Only a clean answer keeps the connection.
    ///
    /// # Errors
    /// The server refuses it, or no answer came in time.
    pub async fn finish(&mut self, sql: &str) -> Result<(), Fault> {
        self.batch(sql).await?;
        self.open = false;
        Ok(())
    }

    /// One statement with its values, bound as prepared. Gives its rows and counts.
    ///
    /// # Errors
    /// The server refuses it, or it runs past its limit.
    pub async fn exec(&mut self, sql: &str, args: Vec<Value>) -> Result<Answer, Fault> {
        let limit = self.limit;
        let inner = self.send()?;
        let answer = timeout(limit, inner.exec::<Row, _, _>(sql, args)).await;
        match answer {
            Ok(Ok(rows)) => {
                let answer = Answer {
                    rows,
                    affected: inner.affected_rows(),
                    last_id: inner.last_insert_id().unwrap_or(0),
                };
                self.running = false;
                Ok(answer)
            }
            Ok(Err(error)) => {
                self.running = false;
                Err(from_error(&error))
            }
            Err(_) => Err(self.too_slow()),
        }
    }

    /// The step of the generated keys of this session. Asked each time, because a
    /// pooled session keeps the value that the server had when it connected.
    ///
    /// # Errors
    /// The server does not answer with a number.
    pub async fn increment(&mut self) -> Result<u64, Fault> {
        let answer = self.exec("SELECT @@SESSION.auto_increment_increment", Vec::new()).await?;
        let cell = answer.rows.first().and_then(|row| row.as_ref(0));
        let step = match cell.map(|cell| value::datum(Kind::Int, cell)) {
            Some(Ok(v2_db::datum::Datum::Int(step))) => u64::try_from(step).ok(),
            _ => None,
        };
        step.filter(|step| *step >= 1)
            .ok_or_else(|| Fault::Broken("auto_increment_increment is not a number of 1 or more".into()))
    }

    /// Closes the connection and waits for it.
    pub async fn close(mut self) {
        if let Some(inner) = self.inner.take() {
            let _ = timeout(STOP, inner.disconnect()).await;
        }
    }

    /// A statement past its limit. The answer does not wait for the kill.
    fn too_slow(&mut self) -> Fault {
        self.kill();
        self.running = false;
        self.lost = true;
        Fault::TooSlow
    }

    /// A second connection, outside the pool (which may be full), ends this one
    /// on the server, so a running statement stops and its locks go at once.
    /// Closing the socket alone lets the statement run to its end.
    fn kill(&self) {
        let Some(inner) = &self.inner else { return };
        let id = inner.id();
        let opts = self.opts.clone();
        self.runtime.spawn(async move {
            let kill = async move {
                let mut other = mysql_async::Conn::new(opts).await?;
                other.query_drop(format!("KILL CONNECTION {id}")).await?;
                other.disconnect().await
            };
            // A failed kill is not reported: this connection is closed either way.
            let _ = timeout(STOP, kill).await;
        });
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // A clean connection goes back to the pool when `inner` is dropped.
        if !(self.running || self.lost || self.open) {
            return;
        }
        if self.running {
            self.kill();
        }
        if let Some(inner) = self.inner.take() {
            self.runtime.spawn(async move {
                let _ = timeout(STOP, inner.disconnect()).await;
            });
        }
    }
}

/// True when the connection cannot be trusted any more: it is closed, or its state
/// is unknown after a fault.
#[must_use]
pub fn lost(fault: &Fault) -> bool {
    matches!(fault, Fault::Unavailable(_) | Fault::Broken(_) | Fault::TooSlow)
}
