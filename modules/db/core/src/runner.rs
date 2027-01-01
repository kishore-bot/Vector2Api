//! Runs a plan: one read without a transaction, else begin, the trips, commit.
//! A run that the database cannot finish now (`Contended`) is run again at most
//! three times, with a random pause. Calls in an open transaction are never
//! run again: the caller decides.

use std::borrow::Cow;

use crate::cursor;
use crate::datum::Datum;
use crate::db::Db;
use crate::driver::{Begin, Driver, Fault};
use crate::failure::Failure;
use crate::fill::{self, Ctx};
use crate::gate;
use crate::op::Op;
use crate::program::Program;
use crate::ready::{Ready, Variant};
use crate::reply::{self, Done, Out};
use crate::retry::{backoff, Pause};
use crate::rules::Rights;

/// Most runs of one call, the first one included.
const ATTEMPTS: u32 = 3;

/// Where the statements of a run go: a transaction of the run, or the one read.
pub enum Link<'t, T> {
    Tx(&'t mut T),
    Once(Begin, bool),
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
        self.run_routed(plan, tx, tenant, now, args, json, rights, false, None).await
    }

    /// [`Db::run_ruled`], also on a replica or under the lock `lock`. Public for
    /// the tests of `lock=`; the engine comes through the services.
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub async fn run_routed(
        &self,
        plan: usize,
        tx: Option<u64>,
        tenant: Option<Datum>,
        now: i64,
        args: &[Datum],
        json: bool,
        rights: &Rights,
        replica: bool,
        // The lock of a command that is answered without Python.
        lock: Option<i64>,
    ) -> Result<Out, Failure> {
        let ready = self
            .plans
            .get(plan)
            .ok_or_else(|| Failure::Fault(Fault::Broken(format!("there is no plan {plan}"))))?;
        let tenant = tenant.unwrap_or(Datum::Null);
        let number = ready.pick(args, &self.rule_sets, rights, &tenant)?;
        let variant = ready.variant(&self.catalog, number)?;
        let program = &variant.program;
        if program.tenant && tenant.is_null() {
            return Err(Failure::refused(
                "E_FORBIDDEN",
                "this request has no tenant, so the database cannot be used for it",
            ));
        }
        // A page's cursor text is read back into its values before anything runs.
        let decoded = cursor::apply(&program.cursors, args, self.keys.as_deref(), &tenant)?;
        let asked = args;
        let args = decoded.as_deref().unwrap_or(args);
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
        match (tx, ready.keep) {
            (Some(id), _) => self.in_transaction(ready, &variant, id, &ctx, json).await,
            // Always in a transaction: the lock is taken and held by it.
            (None, _) if lock.is_some() => {
                let out = self.own(ready, &variant, &ctx, json, false, lock).await;
                if !ready.tables.writes.is_empty() {
                    self.cache.send().await;
                }
                out
            }
            (None, Some(keep)) => self.kept(ready, keep, number, &variant, asked, &ctx, json).await,
            (None, None) => {
                let out = self.alone_routed(ready, &variant, &ctx, json, replica && !program.writes).await;
                // Other machines hear of the write before the caller does.
                if !ready.tables.writes.is_empty() {
                    self.cache.send().await;
                }
                out
            }
        }
    }

    /// A run without an open transaction of the caller.
    pub(crate) async fn alone(
        &self,
        ready: &Ready<D>,
        variant: &Variant<D>,
        ctx: &Ctx<'_>,
        json: bool,
    ) -> Result<Out, Failure> {
        self.alone_routed(ready, variant, ctx, json, false).await
    }

    async fn alone_routed(
        &self,
        ready: &Ready<D>,
        variant: &Variant<D>,
        ctx: &Ctx<'_>,
        json: bool,
        replica: bool,
    ) -> Result<Out, Failure> {
        let program = &variant.program;
        if self.binds(ready, ctx) {
            return self.own(ready, variant, ctx, json, false, None).await;
        }
        let writes = if program.single || self.joins(variant) {
            false
        } else if self.takes_alone(ready, variant)? {
            true
        } else {
            return self.own(ready, variant, ctx, json, replica, None).await;
        };
        // One statement that commits by itself.
        let mut written = self.cache.writing(&ready.tables.writes);
        if writes {
            self.cache.mark(&mut written).await;
            written.committing();
        }
        let begin = Begin {
            writes,
            limit: self.statement,
        };
        let done = self.exec(ready, variant, Link::Once(begin, replica), ctx).await;
        written.ran(&done);
        reply::write(&program.reply, &done?, ctx, json).inspect_err(|error| self.log_form(program, error))
    }

    /// A run with its own transaction. Contended runs start again, from the begin.
    async fn own(
        &self,
        ready: &Ready<D>,
        variant: &Variant<D>,
        ctx: &Ctx<'_>,
        json: bool,
        replica: bool,
        lock: Option<i64>,
    ) -> Result<Out, Failure> {
        let program = &variant.program;
        // Held over every attempt and given back after the last commit or rollback.
        let mut turn = match lock {
            Some(key) => self.turn(key).await?,
            None => None,
        };
        if replica && let Some(mut tx) = self.driver.begin_replica().await {
            let read = self.exec(ready, variant, Link::Tx(&mut tx), ctx);
            match tokio::time::timeout(self.driver.replica_timeout(), read).await {
                Ok(Ok(done)) => {
                    if let Ok(out) = reply::write(&program.reply, &done, ctx, json)
                        && self.driver.commit(tx).await.is_ok()
                    {
                        return Ok(out);
                    }
                }
                // A check that said no is an answer, not a fault of the copy. The main
                // database decides: it may know a newer row.
                Ok(Err(Failure::Refused(_) | Failure::Marked(..))) => {
                    let _ = self.driver.commit(tx).await;
                }
                Ok(Err(Failure::Fault(_))) | Err(_) => {
                    self.driver.failed_replica(&tx);
                    // Dropping the lease closes its connection without delaying fallback.
                    drop(tx);
                }
            }
        }
        let begin = Begin {
            writes: program.writes,
            limit: self.statement,
        };
        let mut attempt = 0;
        loop {
            // Dropped at the end of each attempt, after its commit or rollback.
            let mut written = self.cache.writing(&ready.tables.writes);
            let scoped = self.binds(ready, ctx);
            let opened = if let Some(key) = lock {
                self.begin_noted(begin, key).await
            } else if program.writes || scoped {
                self.driver.begin(begin).await
            } else {
                self.driver.begin_reads(begin).await
            };
            let mut tx = opened.map_err(|fault| self.log_fault(fault))?;
            let bound = if scoped { self.driver.bind_tenant(&mut tx, ctx.tenant).await } else { Ok(()) };
            let result = match bound {
                Ok(()) => self.exec(ready, variant, Link::Tx(&mut tx), ctx).await,
                Err(error) => Err(self.log_fault(error)),
            };
            // As in `Db::end`: nothing of an early lock is told before the disk.
            let early = lock.and_then(|_| self.driver.early(&tx));
            let mut waited = false;
            let outcome = match result {
                Ok(done) => match reply::write(&program.reply, &done, ctx, json)
                    .inspect_err(|error| self.log_form(program, error))
                {
                    Ok(out) => {
                        if program.writes {
                            self.cache.mark(&mut written).await;
                            written.committing();
                        }
                        let mut done = self.driver.commit(tx).await.map_err(|fault| self.log_fault(fault));
                        if let Some(number) = early && done.is_ok() {
                            // The lock is free, so the line moves while the disk works.
                            drop(turn.take());
                            waited = true;
                            done = self.flushed(number).await;
                        }
                        written.ran(&done);
                        done.map(|()| out)
                    }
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
            drop(written);
            match outcome {
                Ok(out) => return Ok(out),
                Err(error) if attempt + 1 < ATTEMPTS && is_contended(&error) => {
                    self.pause.pause(backoff(attempt)).await;
                    attempt += 1;
                }
                // A refusal may rest on a row that is not on the disk yet.
                Err(error) => {
                    if let Some(number) = early && !waited {
                        drop(turn.take());
                        self.flushed(number).await?;
                    }
                    return Err(error);
                }
            }
        }
    }

    /// Whether the reads of the variant go as one statement on this database.
    fn joins(&self, variant: &Variant<D>) -> bool {
        variant.together.as_ref().is_some_and(|found| found.prepared(&self.driver, &self.catalog).is_some())
    }

    /// Whether the tenant must be bound first: only for a plan of the app with a
    /// table of a tenant. The tables of modules have no policy, and their calls name
    /// no tenant, also inside the transaction of a command. Fixed SQL of a module may
    /// read a table of the app, so it is bound when the call names a tenant.
    fn binds(&self, ready: &Ready<D>, ctx: &Ctx<'_>) -> bool {
        let tables = &ready.tables;
        self.driver.tenant_scoped()
            && (self.own && tables.tenant || tables.fixed && !ctx.tenant.is_null())
    }

    /// Whether the plan is one `take` that the driver can run without a transaction.
    fn takes_alone(&self, ready: &Ready<D>, variant: &Variant<D>) -> Result<bool, Failure> {
        let program = &variant.program;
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
        Ok(self.driver.runs_alone(ready.prepared(&self.driver, &self.catalog, variant, 0)?))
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
        variant: &Variant<D>,
        id: u64,
        ctx: &Ctx<'_>,
        json: bool,
    ) -> Result<Out, Failure> {
        let program = &variant.program;
        let mut lease = self.sessions.take(id, program.writes)?;
        let result = match lease.tx() {
            Ok(open) => {
                // Before the statement: a failed or cancelled one may have written.
                open.writes.add(&ready.tables.writes);
                let bound = if self.binds(ready, ctx) {
                    self.driver.bind_tenant(&mut open.tx, ctx.tenant).await
                } else {
                    Ok(())
                };
                match bound {
                    Ok(()) => self.exec(ready, variant, Link::Tx(&mut open.tx), ctx).await,
                    Err(error) => Err(self.log_fault(error)),
                }
            }
            Err(fault) => Err(Failure::Fault(fault)),
        };
        let outcome = result.and_then(|done| {
            reply::write(&program.reply, &done, ctx, json).inspect_err(|error| self.log_form(program, error))
        });
        let poison = match &outcome {
            Ok(_) => false,
            Err(error) => program.writes || matches!(error, Failure::Fault(_)),
        };
        if let Some(open) = lease.give_back(poison) {
            let _ = self.driver.rollback(open.tx).await;
        }
        outcome
    }

    /// Runs the trips of one variant. Slots are filled in place; each statement
    /// result is kept for the trips after it and for the reply.
    async fn exec(
        &self,
        ready: &Ready<D>,
        variant: &Variant<D>,
        mut link: Link<'_, D::Tx>,
        ctx: &Ctx<'_>,
    ) -> Result<Done<D::Rows>, Failure> {
        let program = &variant.program;
        let mut slots = vec![Datum::Null; program.slots];
        let mut results: Vec<Option<D::Rows>> = (0..program.ops.len()).map(|_| None).collect();
        for trip in &program.trips {
            fill::fill(&trip.fills, ctx, &mut slots, &results)?;
            fill::check(&trip.checks, &slots)?;
            match trip.ops.len() {
                0 => {}
                1 => {
                    let index = trip.ops.start;
                    let statement = ready.prepared(&self.driver, &self.catalog, variant, index)?;
                    let values = values_of(variant, index, &slots)?;
                    let result = match &mut link {
                        Link::Tx(tx) => self.driver.run(tx, statement, &values).await,
                        Link::Once(begin, true) => self.driver.once_replica(*begin, statement, &values).await,
                        Link::Once(begin, false) => self.driver.once(*begin, statement, &values).await,
                    };
                    let rows = result.map_err(|fault| self.named(&program.ops[index], fault))?;
                    results[index] = Some(rows);
                }
                _ if let Link::Once(begin, replica) = &link => {
                    let found = variant.together.as_ref();
                    let Some((found, statement)) =
                        found.and_then(|found| found.prepared(&self.driver, &self.catalog).map(|made| (found, made)))
                    else {
                        return Err(Failure::Fault(Fault::Broken(
                            "a read without a transaction has more than one statement".into(),
                        )));
                    };
                    let values = found.statement.values(&slots);
                    let rows = if *replica {
                        self.driver.together_replica(*begin, statement, &values).await
                    } else {
                        self.driver.run_together(*begin, statement, &values).await
                    }.map_err(|fault| self.named(&program.ops[found.ops.start], fault))?;
                    for (index, each) in found.ops.clone().zip(rows) {
                        results[index] = Some(each);
                    }
                }
                _ => {
                    let Link::Tx(tx) = &mut link else {
                        return Err(Failure::Fault(Fault::Broken(
                            "a read without a transaction has more than one statement".into(),
                        )));
                    };
                    // The reads behind the last write may go as one statement.
                    let tail = variant
                        .tails
                        .iter()
                        .find(|tail| tail.ops.end == trip.ops.end && tail.ops.start >= trip.ops.start)
                        .and_then(|tail| Some((tail, tail.prepared(&self.driver, &self.catalog)?)));
                    let single = trip.ops.start..tail.map_or(trip.ops.end, |(tail, _)| tail.ops.start);
                    let mut values = Vec::with_capacity(trip.ops.len());
                    for index in single.clone() {
                        values.push(values_of(variant, index, &slots)?);
                    }
                    if let Some((tail, _)) = tail {
                        values.push(tail.statement.values(&slots));
                    }
                    let mut batch = Vec::with_capacity(values.len());
                    for (index, values) in single.zip(&values) {
                        let statement = ready.prepared(&self.driver, &self.catalog, variant, index)?;
                        batch.push((statement, values.as_ref()));
                    }
                    if let (Some((_, statement)), Some(values)) = (tail, values.last()) {
                        batch.push((statement, values.as_ref()));
                    }
                    let mut rows = self
                        .driver
                        .run_all(tx, &batch)
                        .await
                        .map_err(|(place, fault)| {
                            let index = trip.ops.start + place.min(trip.ops.len() - 1);
                            self.named(&program.ops[index], fault)
                        })?;
                    if let Some((tail, statement)) = tail {
                        let parts = rows
                            .pop()
                            .ok_or_else(|| Fault::Broken("the joined read gave no answer".into()))
                            .and_then(|one| self.driver.split_together(statement, one))
                            .map_err(|fault| self.named(&program.ops[tail.ops.start], fault))?;
                        rows.extend(parts);
                    }
                    for (index, found) in trip.ops.clone().zip(rows) {
                        results[index] = Some(found);
                    }
                }
            }
            for expect in &trip.expects {
                if let Some(failure) = gate::expect(expect, &results, &slots)? {
                    return Err(match failure {
                        // Not in the log: a row that is not there is an answer, not trouble.
                        Failure::Fault(fault) => self.name(&program.ops[expect.op], fault),
                        named @ (Failure::Refused(_) | Failure::Marked(..)) => named,
                    });
                }
            }
            for (node, refusal) in &trip.gates {
                if !gate::holds(node, &slots)? {
                    return Err(Failure::Refused(refusal.clone()));
                }
            }
        }
        self.reached();
        Ok(Done { slots, results })
    }
}

/// The values of one statement out of the slots of the run.
fn values_of<'v, D: Driver>(
    variant: &Variant<D>,
    index: usize,
    slots: &'v [Datum],
) -> Result<Cow<'v, [Datum]>, Fault> {
    variant
        .statements
        .get(index)
        .map(|statement| statement.values(slots))
        .ok_or_else(|| Fault::Broken("the statement is missing".into()))
}

fn is_contended(error: &Failure) -> bool {
    matches!(error, Failure::Fault(Fault::Contended(_)))
}
