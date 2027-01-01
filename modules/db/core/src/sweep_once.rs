//! Old rows of `@command(once=True)` are removed for every tenant, also one that
//! sends no more keys. This is the engine's own work, so the statements have no
//! tenant. One worker does it at a time: it first takes the lease, a row of the
//! same table, which only one of them can change within a period.

use std::time::Duration;

use crate::datum::Datum;
use crate::db::Db;
use crate::driver::{Begin, Driver, Fault, Rows};
use crate::failure::Failure;
use crate::model::{FieldId, Model, ModelId};
use crate::op::{Filter, Op, Put, Slot};
use crate::plan::{Order, Sign};
use crate::retry::Pause;

/// The table of `vector2/db/once.py`.
pub const ONCE_TABLE: &str = "vector2_idempotency_keys";
/// How often the workers ask, and so how long a lease is held.
pub const SWEEP_PERIOD: Duration = Duration::from_secs(600);
/// The id of the lease row. A claim is named by 64 hex digits, so never this.
const LEASE: &str = "sweep";
/// Tries of one statement while the database is busy, and the pause before the
/// second one; it doubles each time, 1.5 s in all.
const TRIES: u32 = 5;
const BUSY_PAUSE: Duration = Duration::from_millis(100);
/// Rows of one transaction, and transactions of one sweep.
const BLOCK: i64 = 200;
const BLOCKS: u32 = 500;

impl<D: Driver, P: Pause> Db<D, P> {
    /// Removes the rows that were made before `before` (microseconds), in small
    /// parts, when no other worker has swept in this period. Gives their number.
    ///
    /// # Errors
    /// The database failed. The parts before it stay removed.
    pub async fn sweep_once(&self, now: i64, before: i64) -> Result<u64, Failure> {
        let Some((number, model)) = self.catalog.models.iter().enumerate().find(|(_, model)| &*model.table == ONCE_TABLE)
        else {
            return Ok(0);
        };
        let id = ModelId(u16::try_from(number).unwrap_or(u16::MAX));
        if !self.take_lease(id, model, now).await? {
            return Ok(0);
        }
        let made = self.once_field(model, "made")?;
        let older = |slot| Filter::Compare { field: made, sign: Sign::Less, slot: Slot(slot) };
        let not_lease = Filter::Compare { field: model.key, sign: Sign::NotEqual, slot: Slot(1) };
        let select = self.once_statement(&Op::Select {
            model: id,
            fields: vec![model.key],
            filter: Filter::All(vec![older(0), not_lease]),
            order: vec![Order { field: made, down: false }],
            limit: Slot(2),
            lock: false,
        })?;
        // The age again: a row may have been claimed anew since it was read.
        let delete = self.once_statement(&Op::Delete {
            model: id,
            filter: Filter::All(vec![Filter::In { field: model.key, slot: Slot(0) }, older(1)]),
        })?;
        let mut removed = 0;
        for _ in 0..BLOCKS {
            let asked = [Datum::Time(before), Datum::Text(LEASE.into()), Datum::Int(BLOCK)];
            let rows = self.one_statement(&select, &asked, false).await?;
            let mut ids = Vec::with_capacity(rows.len());
            for row in 0..rows.len() {
                ids.push(rows.get(row, 0)?);
            }
            let found = ids.len();
            if found > 0 {
                let values = [Datum::List(ids.into()), Datum::Time(before)];
                removed += self.one_statement(&delete, &values, true).await?.count();
            }
            if i64::try_from(found).unwrap_or(BLOCK) < BLOCK {
                break;
            }
        }
        Ok(removed)
    }

    /// True for the one worker that sweeps now.
    async fn take_lease(&self, id: ModelId, model: &Model, now: i64) -> Result<bool, Failure> {
        // The row is added once, old, and then only changes.
        let mut values = vec![(model.key, Put::Slot(Slot(0)))];
        let mut given = vec![Datum::Text(LEASE.into())];
        for name in ["tenant_id", "user_id", "route", "digest", "token", "answer", "made"] {
            let slot = Slot(u16::try_from(given.len()).unwrap_or(u16::MAX));
            values.push((self.once_field(model, name)?, Put::Slot(slot)));
            given.push(match name {
                "answer" => Datum::Bytes(Vec::new().into()),
                "made" => Datum::Time(0),
                _ => Datum::Text("".into()),
            });
        }
        let add = self.once_statement(&Op::Upsert {
            model: id,
            values,
            conflict: vec![model.key],
            find: Filter::Compare { field: model.key, sign: Sign::Equal, slot: Slot(0) },
            guard: Filter::All(Vec::new()),
            set: Vec::new(),
            owned: Vec::new(),
            give: Vec::new(),
        })?;
        self.one_statement(&add, &given, true).await?;

        let made = self.once_field(model, "made")?;
        let take = self.once_statement(&Op::Update {
            model: id,
            filter: Filter::All(vec![
                Filter::Compare { field: model.key, sign: Sign::Equal, slot: Slot(1) },
                Filter::Compare { field: made, sign: Sign::Less, slot: Slot(2) },
            ]),
            set: vec![(made, Put::Slot(Slot(0)))],
            owned: Vec::new(),
            give: Vec::new(),
        })?;
        // A little less than a period, so that the next round is not missed.
        let held = i64::try_from((SWEEP_PERIOD * 9 / 10).as_micros()).unwrap_or(i64::MAX);
        let values = [Datum::Time(now), Datum::Text(LEASE.into()), Datum::Time(now.saturating_sub(held))];
        Ok(self.one_statement(&take, &values, true).await?.count() == 1)
    }

    fn once_field(&self, model: &Model, name: &str) -> Result<FieldId, Failure> {
        let place = model.fields.iter().position(|field| &*field.name == name);
        place
            .and_then(|at| u16::try_from(at).ok())
            .map(FieldId)
            .ok_or_else(|| self.log_fault(Fault::Broken(format!("{ONCE_TABLE} has no field {name}"))))
    }

    fn once_statement(&self, op: &Op) -> Result<D::Prepared, Failure> {
        self.driver
            .prepare(&self.catalog, op)
            .map_err(|why| self.log_fault(Fault::Broken(format!("sweep of {ONCE_TABLE}: {why}"))))
    }

    /// One statement in a transaction of its own. A busy database is asked again
    /// a few times: giving up would leave the old rows for a whole period, and with
    /// the lease taken no other worker would sweep in it.
    async fn one_statement(&self, op: &D::Prepared, values: &[Datum], writes: bool) -> Result<D::Rows, Failure> {
        let mut attempt = 0;
        loop {
            match self.tried(op, values, writes).await {
                Err(Failure::Fault(Fault::Contended(_) | Fault::Unavailable(_))) if attempt + 1 < TRIES => {
                    self.pause.pause(BUSY_PAUSE * (1 << attempt)).await;
                    attempt += 1;
                }
                done => return done,
            }
        }
    }

    async fn tried(&self, op: &D::Prepared, values: &[Datum], writes: bool) -> Result<D::Rows, Failure> {
        let begin = Begin { writes, limit: self.statement };
        let mut tx = self.driver.begin(begin).await.map_err(|fault| self.log_fault(fault))?;
        match self.driver.run(&mut tx, op, values).await {
            Ok(rows) => {
                self.driver.commit(tx).await.map_err(|fault| self.log_fault(fault))?;
                Ok(rows)
            }
            Err(fault) => {
                let _ = self.driver.rollback(tx).await;
                Err(self.log_fault(fault))
            }
        }
    }
}
