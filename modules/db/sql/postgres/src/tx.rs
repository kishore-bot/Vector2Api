//! A transaction on one leased connection. `BEGIN` travels with the first
//! statement. After a failed statement only a rollback is sent: COMMIT is never
//! sent, and a closed transaction takes no statement.

use std::time::{Duration, Instant};

use futures_util::future::{join, join_all};
use v2_db::datum::Datum;
use v2_db::driver::{Begin, Fault};
use v2_db::long_tx::LongTransaction;

use crate::conn::{Conn, exec, stale, STOP_TIMEOUT};
use crate::error::AFTER_FAILED;
use crate::pool::Lease;
use crate::rows::PgRows;
use crate::statement::Prepared;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Open,
    /// A statement failed, or its future was dropped before it answered. Only a
    /// rollback follows.
    Faulted,
    /// Committed, rolled back, or lost. Takes nothing more.
    Done,
}

impl State {
    /// Before a statement is awaited. If its future is dropped half way, the
    /// state stays here, so no COMMIT is sent for a statement nobody saw succeed.
    fn enter(&mut self) {
        *self = State::Faulted;
    }

    /// After every statement of a call answered without a fault.
    fn leave(&mut self) {
        *self = State::Open;
    }
}

/// The fault of a statement inside a transaction with no fault seen before it.
/// tokio-postgres can lose a statement timeout that comes at the end of `prepare`
/// (rust-postgres issue 1394); the next statement then only hears that the
/// transaction is over.
fn unseen(fault: Fault) -> Fault {
    match fault {
        Fault::Broken(message) if message.starts_with(AFTER_FAILED) => Fault::TooSlow,
        other => other,
    }
}

/// One open transaction. Dropped without `commit` or `rollback`, its connection
/// is closed, and the server rolls the transaction back.
pub struct PgTx {
    lease: Option<Lease>,
    /// The `BEGIN` that has not been sent yet.
    begin: Option<String>,
    /// No transaction at all: reads in autocommit, so nothing is to be ended.
    plain: bool,
    state: State,
    /// Set: COMMIT does not wait for the disk, and the caller flushes before it
    /// answers. The number of the flush connection of that time.
    early: Option<u64>,
    pub(crate) replica: Option<usize>,
    tenant: Option<String>,
    /// `transaction_timeout`: nothing runs or is committed after it.
    deadline: Option<Instant>,
    /// Says at the end that it was long.
    long: Option<LongTransaction>,
}

impl PgTx {
    /// `standing` is the statement limit that every connection is opened with.
    pub(crate) fn new(lease: Lease, begin: Begin, standing: Duration) -> Self {
        Self {
            lease: Some(lease),
            begin: Some(opening(begin, standing)),
            plain: false,
            state: State::Open,
            early: None,
            replica: None,
            tenant: None,
            deadline: None,
            long: None,
        }
    }

    /// The limits of a transaction of the app, from now on.
    pub(crate) fn limit(&mut self, longest: Duration, long: Option<LongTransaction>) {
        self.deadline = Some(Instant::now() + longest);
        self.long = long;
    }

    /// Several reads without a transaction. Each statement has the time limit of
    /// the entry, which every connection is opened with, and a dropped call still
    /// closes the connection and cancels what runs (`pool::Lease`).
    pub(crate) fn reads(lease: Lease) -> Self {
        Self { lease: Some(lease), begin: None, plain: true, state: State::Open, early: None, replica: None, tenant: None, deadline: None, long: None }
    }

    /// The lock of `lock=` goes with `BEGIN`. The server ends that text, and so
    /// its wait, before it starts the statement behind it: at READ COMMITTED that
    /// statement reads what the holder before has committed. A wait that fails
    /// leaves the transaction aborted, so nothing behind it runs.
    pub(crate) fn lock(&mut self, key: i64, early: Option<u64>) {
        if let Some(begin) = &mut self.begin {
            self.early = early;
            take_lock(begin, key, early.is_some());
        }
    }

    /// Whether how this ends must wait for a flush: an early lock that was sent.
    pub(crate) fn early(&self) -> Option<u64> {
        self.early.filter(|_| self.begin.is_none())
    }

    /// Binds the verified tenant locally, once. A transaction cannot change tenant.
    pub(crate) async fn bind_tenant(&mut self, tenant: &Datum) -> Result<(), Fault> {
        self.check_open()?;
        let number;
        let text = match tenant {
            Datum::Text(text) => text.as_ref(),
            Datum::Int(value) => {
                number = value.to_string();
                &number
            }
            // The policy would hide every row, and the call would succeed.
            Datum::Null => return Err(Fault::Broken("a table with a tenant is used and no tenant is bound".into())),
            _ => return Err(Fault::Form("the tenant must be text, UUID or an integer".into())),
        };
        if let Some(bound) = &self.tenant {
            if bound == text {
                return Ok(());
            }
            self.state.enter();
            return Err(Fault::Form("the tenant changed inside a database transaction".into()));
        }
        if self.plain {
            return Err(Fault::Broken("row security needs a database transaction".into()));
        }
        self.state.enter();
        let lease = self.lease.as_mut().ok_or(Fault::Closed)?;
        let conn = lease.conn();
        let values = [Datum::Text(text.into())];
        if let Some(begin) = self.begin.take() {
            let (began, bound) = conn.control_and_run(&begin, crate::rls::BIND, &values).await;
            began?;
            bound.map_err(unseen)?;
        } else {
            conn.run(crate::rls::BIND, &values).await.map_err(unseen)?;
        }
        self.tenant = Some(text.to_owned());
        self.state.leave();
        Ok(())
    }

    fn late(&self) -> bool {
        self.deadline.is_some_and(|deadline| Instant::now() >= deadline)
    }

    fn check_open(&self) -> Result<(), Fault> {
        if self.state == State::Open && self.late() {
            return Err(Fault::TooSlow);
        }
        match self.state {
            State::Open => Ok(()),
            State::Faulted => Err(Fault::Broken(
                "an earlier statement failed; only a rollback is possible".into(),
            )),
            State::Done => Err(Fault::Closed),
        }
    }

    /// A check after a statement failed (for example a missing owner): the
    /// later commit must be refused, so the transaction is faulted.
    pub(crate) fn mark_faulted(&mut self) {
        if self.state == State::Open {
            self.state.enter();
        }
    }


    /// One statement. The first one also sends `BEGIN`, in the same trip.
    pub(crate) async fn run(&mut self, prepared: &Prepared, values: &[Datum]) -> Result<PgRows, Fault> {
        self.check_open()?;
        self.state.enter();
        let begin = self.begin.take();
        let answer = match self.lease.as_mut() {
            None => Err(Fault::Closed),
            Some(lease) if prepared.idle(values) => {
                // `BEGIN` goes all the same: the lock of `lock=` is in it.
                let began = match begin {
                    Some(begin) => lease.conn().batch(&begin).await,
                    None => Ok(()),
                };
                began.map(|()| PgRows::new(Vec::new(), 0)).map_err(unseen)
            }
            Some(lease) => one(lease.conn(), begin, &prepared.sql, values).await.map_err(unseen),
        };
        if answer.is_ok() {
            self.state.leave();
        }
        answer
    }

    /// Several statements sent without waiting between them. The answers are
    /// those before the first fault in the order given, and then that fault with
    /// the statement that had it (0 for `BEGIN`): the caller looks at the earlier
    /// answers first. After a fault the transaction is faulted.
    pub(crate) async fn run_all(&mut self, ops: &[(&Prepared, &[Datum])]) -> Answers {
        if let Err(fault) = self.check_open() {
            return (Vec::new(), Some((0, fault)));
        }
        self.state.enter();
        let begin = self.begin.take();
        let answer = match self.lease.as_mut() {
            None => (Vec::new(), Some((0, Fault::Closed))),
            Some(lease) => {
                let (rows, fault) = all(lease.conn(), begin, ops).await;
                (rows, fault.map(|(at, fault)| (at, unseen(fault))))
            }
        };
        if answer.1.is_none() {
            self.state.leave();
        }
        answer
    }

    /// `Ok` only after the server has run COMMIT. COMMIT is sent only when every
    /// statement of the transaction was seen to succeed; otherwise the transaction
    /// is rolled back and the answer is a fault. The command tag of COMMIT is not
    /// visible in tokio-postgres, so this check does not read it.
    pub(crate) async fn commit(mut self) -> Result<(), Fault> {
        let faulted = self.state == State::Faulted;
        let unsent = self.begin.take().is_some();
        let Some(mut lease) = self.lease.take() else {
            self.state = State::Done;
            return Err(Fault::Closed);
        };
        self.state = State::Done;
        if !faulted && !unsent && self.late() {
            end(&mut lease, "ROLLBACK").await?;
            return Err(Fault::TooSlow);
        }
        if faulted && self.plain {
            lease.discard().await;
            return Err(Fault::Broken("a statement failed".into()));
        }
        if faulted {
            end(&mut lease, "ROLLBACK").await?;
            return Err(Fault::Broken(
                "a statement failed before COMMIT; the transaction was rolled back".into(),
            ));
        }
        if unsent || self.plain {
            // Nothing ran, or nothing was opened: nothing to commit.
            lease.release().await;
            return Ok(());
        }
        end(&mut lease, "COMMIT").await
    }

    /// Ends the transaction without committing.
    pub(crate) async fn rollback(mut self) -> Result<(), Fault> {
        let unsent = self.begin.take().is_some();
        let faulted = self.state == State::Faulted;
        let Some(mut lease) = self.lease.take() else {
            self.state = State::Done;
            return Err(Fault::Closed);
        };
        self.state = State::Done;
        if self.plain && faulted {
            // There is no ROLLBACK to show whether the connection still answers.
            lease.discard().await;
            return Ok(());
        }
        if unsent || self.plain {
            lease.release().await;
            return Ok(());
        }
        end(&mut lease, "ROLLBACK").await
    }
}

/// The text that opens a transaction. `SET LOCAL` lasts until its end; it is
/// only sent for a limit that the connection does not have already.
fn opening(begin: Begin, standing: Duration) -> String {
    let access = if begin.writes { "READ WRITE" } else { "READ ONLY" };
    let mut text = format!("BEGIN ISOLATION LEVEL READ COMMITTED {access}");
    let millis = begin.limit.as_millis().max(1);
    if millis != standing.as_millis().max(1) {
        text.push_str(&format!("; SET LOCAL statement_timeout = {millis}"));
    }
    text
}

/// The number is made by Rust; no text of a caller is in it. Quoted, because the
/// smallest `bigint` is no literal of its type.
fn take_lock(begin: &mut String, key: i64, early: bool) {
    if early {
        begin.push_str("; SET LOCAL synchronous_commit = off");
    }
    begin.push_str(&format!("; SELECT pg_advisory_xact_lock('{key}'::bigint)"));
}

/// Sends the end of the transaction. The connection goes back when the answer
/// is clean; otherwise it is closed and the fault is the answer.
pub(crate) async fn end(lease: &mut Lease, sql: &str) -> Result<(), Fault> {
    // A rollback has a limit: on a lost connection it would wait without end, and
    // the sweep of the idle transactions with it. A COMMIT is never given up.
    let done = match sql {
        "ROLLBACK" => tokio::time::timeout(STOP_TIMEOUT, lease.conn().batch(sql))
            .await
            .unwrap_or(Err(Fault::TooSlow)),
        _ => lease.conn().batch(sql).await,
    };
    match done {
        Ok(()) => {
            lease.release_ref().await;
            Ok(())
        }
        Err(fault) => {
            lease.discard_ref().await;
            Err(fault)
        }
    }
}

/// `BEGIN` with the statement, or the statement alone.
async fn one(
    conn: &mut Conn,
    begin: Option<String>,
    sql: &str,
    values: &[Datum],
) -> Result<PgRows, Fault> {
    match begin {
        Some(begin) => {
            let known = conn.knows(sql);
            let (began, answer) = conn.control_and_run(&begin, sql, values).await;
            began?;
            match answer {
                // Nothing else has run in this transaction: it starts again.
                Err(fault) if known && stale(&fault) => {
                    conn.forget(sql);
                    conn.batch("ROLLBACK").await?;
                    let (began, answer) = conn.control_and_run(&begin, sql, values).await;
                    began?;
                    answer
                }
                answer => answer,
            }
        }
        None => conn.run(sql, values).await,
    }
}

/// The answers before the first fault, and that fault with its statement.
pub(crate) type Answers = (Vec<PgRows>, Option<(usize, Fault)>);

/// `BEGIN` (when still unsent) and all statements, sent together. When a plan no
/// longer fits its table, the statements are prepared anew; a transaction that
/// began with this call starts again.
async fn all(conn: &mut Conn, begin: Option<String>, ops: &[(&Prepared, &[Datum])]) -> Answers {
    let known = ops.iter().any(|(prepared, _)| conn.knows(&prepared.sql));
    let answer = sent(conn, begin.as_deref(), ops).await;
    if !matches!(&answer.1, Some((_, fault)) if stale(fault)) {
        return answer;
    }
    for (prepared, _) in ops {
        conn.forget(&prepared.sql);
    }
    if !known || begin.is_none() {
        return answer;
    }
    if let Err(fault) = conn.batch("ROLLBACK").await {
        return (Vec::new(), Some((0, fault)));
    }
    sent(conn, begin.as_deref(), ops).await
}

async fn sent(conn: &mut Conn, begin: Option<&str>, ops: &[(&Prepared, &[Datum])]) -> Answers {
    let mut statements = Vec::with_capacity(ops.len());
    for (index, (prepared, values)) in ops.iter().enumerate() {
        if prepared.idle(values) {
            statements.push(None);
            continue;
        }
        match conn.prepare(&prepared.sql).await {
            Ok(statement) => statements.push(Some(statement)),
            Err(fault) => return (Vec::new(), Some((index, fault))),
        }
    }
    let conn: &Conn = conn;
    let answers = join_all(
        ops.iter()
            .zip(&statements)
            .map(|((_, values), statement)| async move {
                match statement {
                    Some(statement) => exec(conn.client(), statement, values).await,
                    None => Ok(PgRows::new(Vec::new(), 0)),
                }
            }),
    );
    let (began, answers) = match begin {
        Some(begin) => join(conn.batch(begin), answers).await,
        None => (Ok(()), answers.await),
    };
    if let Err(fault) = began {
        return (Vec::new(), Some((0, fault)));
    }
    let mut out = Vec::with_capacity(answers.len());
    for (index, answer) in answers.into_iter().enumerate() {
        match answer {
            Ok(rows) => out.push(rows),
            Err(fault) => return (out, Some((index, fault))),
        }
    }
    (out, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_only_set_when_the_connection_has_another() {
        let five = Duration::from_secs(5);
        let begin = |writes, limit| Begin { writes, limit };
        assert_eq!(opening(begin(true, five), five), "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE");
        assert_eq!(
            opening(begin(false, Duration::from_secs(2)), five),
            "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY; SET LOCAL statement_timeout = 2000"
        );
    }

    #[test]
    fn the_lock_follows_the_limit_in_the_text_of_begin() {
        let five = Duration::from_secs(5);
        let mut text = opening(Begin { writes: true, limit: five }, five);
        take_lock(&mut text, i64::MIN, false);
        assert_eq!(
            text,
            "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE; \
             SELECT pg_advisory_xact_lock('-9223372036854775808'::bigint)"
        );
        let mut early = String::from("BEGIN");
        take_lock(&mut early, 7, true);
        assert_eq!(early, "BEGIN; SET LOCAL synchronous_commit = off; SELECT pg_advisory_xact_lock('7'::bigint)");
    }

    #[test]
    fn an_ended_transaction_nobody_saw_end_is_too_slow() {
        let lost = Fault::Broken(format!("{}: current transaction is aborted", crate::error::AFTER_FAILED));
        assert_eq!(unseen(lost), Fault::TooSlow);
        for other in [Fault::Broken("0A000: cached plan".into()), Fault::Form("x".into())] {
            assert_eq!(unseen(other.clone()), other);
        }
    }

    #[test]
    fn a_dropped_statement_future_leaves_the_transaction_faulted() {
        // A statement is entered, and its future is dropped before it answers.
        let mut state = State::Open;
        state.enter();
        assert_eq!(state, State::Faulted);
        // Only a call that saw every statement succeed sets it back.
        state.leave();
        assert_eq!(state, State::Open);
    }
}
