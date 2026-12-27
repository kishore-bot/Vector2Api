//! Runs a plan: one read without a transaction, else begin, the trips, commit.
//! A run that the database cannot finish now (`Contended`) is run again at most
//! three times, with a random pause. Calls in an open transaction are never
//! run again: the caller decides.

use std::borrow::Cow;
use std::time::Instant;

use crate::cursor;
use crate::datum::Datum;
use crate::db::Db;
use crate::driver::{Begin, Driver, Fault};
use crate::failure::Failure;
use crate::fill::{self, Ctx};
use crate::gate;
use crate::op::Op;
use crate::program::Program;
use crate::ready::Ready;
use crate::reply::{self, Done, Out};
use crate::retry::{backoff, Pause};
use crate::rules::Rights;

/// Most runs of one call, the first one included.
const ATTEMPTS: u32 = 3;

/// Where the statements of a run go: a transaction of the run, or the one read.
pub enum Link<'t, T> {
    Tx(&'t mut T),
    Once(Begin),
}

impl<D: Driver, P: Pause> Db<D, P> {
    /// `db.run/1`. `tx` is an open transaction, or None for a run of its own.
    /// `now` is the time of the call in microseconds.
    pub async fn run(
        &self,
        plan: usize,
        tx: Option<u64>,
        tenant: Option<Datum>,
        now: i64,
        args: &[Datum],
        json: bool,
    ) -> Result<Out, Failure> {
        self.run_ruled(plan, tx, tenant, now, args, json, &Rights::Absent).await
    }

    /// [`Db::run`] with the rule sets and the caller of the call.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_ruled(
        &self,
        plan: usize,
        tx: Option<u64>,
        tenant: Option<Datum>,
        now: i64,
        args: &[Datum],
        json: bool,
        rights: &Rights,
    ) -> Result<Out, Failure> {
        let ready = self
            .plans
            .get(plan)
            .ok_or_else(|| Failure::Fault(Fault::Broken(format!("there is no plan {plan}"))))?;
        let tenant = tenant.unwrap_or(Datum::Null);
        let number = ready.pick(args, &self.rule_sets, rights, &tenant)?;
        let program = &ready.variant(number)?.program;
        // A page's cursor text is read back into its values before anything runs.
        let decoded = cursor::apply(&program.cursors, args)?;
        let args = decoded.as_deref().unwrap_or(args);
        if program.tenant && tenant.is_null() {
            return Err(Failure::refused(
                "E_FORBIDDEN",
                "this request has no tenant, so the database cannot be used for it",
            ));
        }
        let ctx = Ctx {
            args,
            tenant: &tenant,
            now,
            keys: self.keys.as_deref(),
            caller: match rights {
                Rights::Caller(caller) => Some(caller),
                Rights::Absent | Rights::Unruled => None,
            },
        };
        match tx {
            Some(id) => self.in_transaction(ready, number, id, &ctx, json).await,
            None if program.single => {
                let begin = Begin {
                    writes: false,
                    limit: self.statement,
                };
                let done = self.exec(ready, number, Link::Once(begin), &ctx).await?;
                reply::write(&program.reply, &done, &ctx, json).inspect_err(|error| self.log_form(program, error))
            }
            None if self.takes_alone(ready, number)? => {
                let begin = Begin {
                    writes: true,
                    limit: self.statement,
                };
                let done = self.exec(ready, number, Link::Once(begin), &ctx).await?;
                reply::write(&program.reply, &done, &ctx, json).inspect_err(|error| self.log_form(program, error))
            }
            None => self.own(ready, number, &ctx, json).await,
        }
    }

    /// `db.begin/1`: a new transaction, for `async def` code. Idle ones are rolled back first.
    pub async fn begin(&self, writes: bool) -> Result<u64, Failure> {
        self.sweep().await;
        let reserved = self.sessions.reserve()?;
        let id = reserved.id();
        match self
            .driver
            .begin(Begin {
                writes,
                limit: self.statement,
            })
            .await
        {
            Ok(tx) => {
                reserved.opened(writes, tx);
                Ok(id)
            }
            Err(fault) => {
                reserved.failed();
                Err(self.log_fault(fault))
            }
        }
    }

    /// `db.end/1`. After it the number refuses every statement. A commit after a
    /// failed statement is a fault: the transaction is rolled back.
    pub async fn end(&self, id: u64, commit: bool) -> Result<(), Failure> {
        // A statement still runs: the end is marked, and the transaction is rolled
        // back when that statement gives it back.
        let Some((tx, poisoned)) = self.sessions.end(id, commit)? else {
            return Ok(());
        };
        if commit && !poisoned {
            return self.driver.commit(tx).await.map_err(|fault| self.log_fault(fault));
        }
        let _ = self.driver.rollback(tx).await;
        if commit {
            Err(Failure::Fault(Fault::Broken(
                "a statement failed in this transaction, so it was rolled back; nothing was saved".into(),
            )))
        } else {
            Ok(())
        }
    }

    /// Rolls back the transactions that were left idle too long.
    pub async fn sweep(&self) {
        for tx in self.sessions.expired(Instant::now()) {
            let _ = self.driver.rollback(tx).await;
        }
    }

    /// A run with its own transaction. Contended runs start again, from the begin.
    async fn own(
        &self,
        ready: &Ready<D>,
        number: usize,
        ctx: &Ctx<'_>,
        json: bool,
    ) -> Result<Out, Failure> {
        let program = &ready.variant(number)?.program;
        let begin = Begin {
            writes: program.writes,
            limit: self.statement,
        };
        let mut attempt = 0;
        loop {
            let mut tx = self.driver.begin(begin).await.map_err(|fault| self.log_fault(fault))?;
            let result = self.exec(ready, number, Link::Tx(&mut tx), ctx).await;
            let outcome = match result {
                Ok(done) => match reply::write(&program.reply, &done, ctx, json)
                    .inspect_err(|error| self.log_form(program, error))
                {
                    Ok(out) => self
                        .driver
                        .commit(tx)
                        .await
                        .map(|()| out)
                        .map_err(|fault| self.log_fault(fault)),
                    Err(error) => {
                        let _ = self.driver.rollback(tx).await;
                        Err(error)
                    }
                },
                Err(error) => {
                    let _ = self.driver.rollback(tx).await;
                    Err(error)
                }
            };
            match outcome {
                Ok(out) => return Ok(out),
                Err(error) if attempt + 1 < ATTEMPTS && is_contended(&error) => {
                    self.pause.pause(backoff(attempt)).await;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Whether the plan is one `take` that the driver can run without a transaction.
    fn takes_alone(&self, ready: &Ready<D>, number: usize) -> Result<bool, Failure> {
        let program = &ready.variant(number)?.program;
        // The kind of the statement first: every other call stops here.
        if !matches!(program.ops.as_slice(), [Op::Take { .. }]) {
            return Ok(false);
        }
        // Nothing may fail after the statement: it could not be undone. The checks
        // of the trip run before it, so they do not count.
        let [trip] = program.trips.as_slice() else { return Ok(false) };
        if !(trip.gates.is_empty() && trip.expects.is_empty()) {
            return Ok(false);
        }
        Ok(self.driver.runs_alone(ready.prepared(&self.driver, &self.catalog, number, 0)?))
    }

    /// A stored row or document that does not fit its class is found while the
    /// answer is written. The client gets a short text, so the log takes this one.
    fn log_form(&self, program: &Program, error: &Failure) {
        if let Failure::Fault(fault @ (Fault::Form(_) | Fault::Broken(_))) = error {
            self.log_text(&format!("{}: {fault:?}", program.name));
        }
    }

    /// A run in an open transaction. The transaction is out of the table while
    /// it runs; any failure poisons it, because a partial write may be in it.
    async fn in_transaction(
        &self,
        ready: &Ready<D>,
        number: usize,
        id: u64,
        ctx: &Ctx<'_>,
        json: bool,
    ) -> Result<Out, Failure> {
        let program = &ready.variant(number)?.program;
        let mut lease = self.sessions.take(id, program.writes)?;
        let result = match lease.tx() {
            Ok(tx) => self.exec(ready, number, Link::Tx(tx), ctx).await,
            Err(fault) => Err(Failure::Fault(fault)),
        };
        let outcome = result.and_then(|done| {
            reply::write(&program.reply, &done, ctx, json).inspect_err(|error| self.log_form(program, error))
        });
        let poison = match &outcome {
            Ok(_) => false,
            Err(error) => program.writes || matches!(error, Failure::Fault(_)),
        };
        if let Some(tx) = lease.give_back(poison) {
            let _ = self.driver.rollback(tx).await;
        }
        outcome
    }

    /// Runs the trips of one variant. Slots are filled in place; each statement
    /// result is kept for the trips after it and for the reply.
    async fn exec(
        &self,
        ready: &Ready<D>,
        number: usize,
        mut link: Link<'_, D::Tx>,
        ctx: &Ctx<'_>,
    ) -> Result<Done<D::Rows>, Failure> {
        let program = &ready.variant(number)?.program;
        let mut slots = vec![Datum::Null; program.slots];
        let mut results: Vec<Option<D::Rows>> = (0..program.ops.len()).map(|_| None).collect();
        for trip in &program.trips {
            fill::fill(&trip.fills, ctx, &mut slots, &results)?;
            fill::check(&trip.checks, &slots)?;
            match trip.ops.len() {
                0 => {}
                1 => {
                    let index = trip.ops.start;
                    let statement = ready.prepared(&self.driver, &self.catalog, number, index)?;
                    let values = values_of(ready, number, index, &slots)?;
                    let result = match &mut link {
                        Link::Tx(tx) => self.driver.run(tx, statement, &values).await,
                        Link::Once(begin) => self.driver.once(*begin, statement, &values).await,
                    };
                    let rows = result.map_err(|fault| self.named(&program.ops[index], fault))?;
                    results[index] = Some(rows);
                }
                _ => {
                    let Link::Tx(tx) = &mut link else {
                        return Err(Failure::Fault(Fault::Broken(
                            "a read without a transaction has more than one statement".into(),
                        )));
                    };
                    let mut values = Vec::with_capacity(trip.ops.len());
                    for index in trip.ops.clone() {
                        values.push(values_of(ready, number, index, &slots)?);
                    }
                    let mut batch = Vec::with_capacity(trip.ops.len());
                    for (index, values) in trip.ops.clone().zip(&values) {
                        let statement = ready.prepared(&self.driver, &self.catalog, number, index)?;
                        batch.push((statement, values.as_ref()));
                    }
                    let rows = self
                        .driver
                        .run_all(tx, &batch)
                        .await
                        .map_err(|(place, fault)| {
                            let index = trip.ops.start + place.min(trip.ops.len() - 1);
                            self.named(&program.ops[index], fault)
                        })?;
                    for (index, found) in trip.ops.clone().zip(rows) {
                        results[index] = Some(found);
                    }
                }
            }
            for expect in &trip.expects {
                if let Some(failure) = gate::expect(expect, &results)? {
                    return Err(match failure {
                        // Not in the log: a row that is not there is an answer, not trouble.
                        Failure::Fault(fault) => self.name(&program.ops[expect.op], fault),
                        refused @ Failure::Refused(_) => refused,
                    });
                }
            }
            for (node, refusal) in &trip.gates {
                if !gate::holds(node, &slots)? {
                    return Err(Failure::Refused(refusal.clone()));
                }
            }
        }
        Ok(Done { slots, results })
    }
}

/// The values of one statement out of the slots of the run.
fn values_of<'v, D: Driver>(
    ready: &Ready<D>,
    number: usize,
    index: usize,
    slots: &'v [Datum],
) -> Result<Cow<'v, [Datum]>, Fault> {
    ready
        .variant(number)?
        .statements
        .get(index)
        .map(|statement| statement.values(slots))
        .ok_or_else(|| Fault::Broken("the statement is missing".into()))
}

fn is_contended(error: &Failure) -> bool {
    matches!(error, Failure::Fault(Fault::Contended(_)))
}
