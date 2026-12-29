//! Turning the key: every encrypted value that was sealed with an old key is
//! sealed again with the current one, a block of rows in each transaction. A
//! value that changed in between is left as it is: its writer used the new key.
//! The hash of a searchable field is written again with it.

use crate::datum::Datum;
use crate::db::Db;
use crate::driver::{Begin, Driver, Fault, Rows};
use crate::failure::Failure;
use crate::model::{FieldId, Model, ModelId};
use crate::op::{Filter, Op, Put, Slot};
use crate::plan::{Order, Sign};
use crate::retry::Pause;
use crate::seal::{Column, Keys};

/// Rows of one transaction.
const BLOCK: i64 = 200;

/// One encrypted field with the statement that writes it again.
struct Field<D: Driver> {
    column: std::sync::Arc<Column>,
    /// The places of the value and of its hash in a row that was read.
    at: usize,
    beside: Option<usize>,
    write: D::Prepared,
}

impl<D: Driver, P: Pause> Db<D, P> {
    /// Seals every value of this owner again with the current key. Gives how many
    /// values were written.
    ///
    /// # Errors
    /// The database failed, or a value opens with none of the keys. The blocks
    /// before it stay written, so the command can be run again.
    pub async fn turn_key(&self) -> Result<u64, Failure> {
        if self.own
            && self.driver.tenant_scoped()
            && self.catalog.models.iter().any(|model| {
                model.tenant.is_some() && model.fields.iter().any(|field| field.encrypted)
            })
        {
            return Err(Failure::refused("E_FORBIDDEN", "turn-key across tenants needs privileged maintenance with row security"));
        }
        let Some(keys) = self.keys.as_deref() else { return Ok(0) };
        let mut written = 0;
        for (number, model) in self.catalog.models.iter().enumerate() {
            if model.fields.iter().any(|field| field.encrypted) {
                let id = ModelId(u16::try_from(number).unwrap_or(u16::MAX));
                written += self.turn_model(keys, id, model).await?;
            }
        }
        Ok(written)
    }

    async fn turn_model(&self, keys: &Keys, id: ModelId, model: &Model) -> Result<u64, Failure> {
        let prepare = |op: &Op| {
            self.driver
                .prepare(&self.catalog, op)
                .map_err(|why| self.log_fault(Fault::Broken(format!("turn-key of {}: {why}", model.name))))
        };
        // A row that is read: the key, the tenant, then each value and its hash.
        let mut read = vec![model.key];
        let tenant_at = model.tenant.map(|tenant| {
            read.push(tenant);
            read.len() - 1
        });
        let mut fields: Vec<Field<D>> = Vec::new();
        for (number, field) in model.fields.iter().enumerate() {
            if !field.encrypted {
                continue;
            }
            let field_id = FieldId(u16::try_from(number).unwrap_or(u16::MAX));
            let beside = model.blind_of(field_id);
            let at = read.len();
            read.push(field_id);
            let beside_at = beside.map(|beside| {
                read.push(beside);
                read.len() - 1
            });
            let mut set = vec![(field_id, Put::Slot(Slot(0)))];
            if let Some(beside) = beside {
                set.push((beside, Put::Slot(Slot(1))));
            }
            let next = u16::try_from(set.len()).unwrap_or(u16::MAX);
            let filter = Filter::All(vec![
                Filter::Compare { field: model.key, sign: Sign::Equal, slot: Slot(next) },
                Filter::Compare { field: field_id, sign: Sign::Equal, slot: Slot(next + 1) },
            ]);
            let write = prepare(&Op::Update { model: id, filter, set, owned: Vec::new(), give: Vec::new() })?;
            fields.push(Field { column: Column::of(model, field_id), at, beside: beside_at, write });
        }
        let select = |filter: Filter, limit: u16| Op::Select {
            model: id,
            fields: read.clone(),
            filter,
            order: vec![Order { field: model.key, down: false }],
            limit: Slot(limit),
            lock: false,
        };
        let first = prepare(&select(Filter::All(Vec::new()), 0))?;
        let after = Filter::Compare { field: model.key, sign: Sign::Greater, slot: Slot(0) };
        let later = prepare(&select(after, 1))?;

        let begin = Begin { writes: true, limit: self.statement };
        let mut last: Option<Datum> = None;
        let mut written = 0;
        loop {
            // Any model may be sealed again, so every kept answer goes.
            let mut writes = self.cache.writing_all();
            let mut tx = self.driver.begin(begin).await.map_err(|fault| self.log_fault(fault))?;
            let block = async {
                let rows = match &last {
                    None => self.driver.run(&mut tx, &first, &[Datum::Int(BLOCK)]).await?,
                    Some(key) => self.driver.run(&mut tx, &later, &[key.clone(), Datum::Int(BLOCK)]).await?,
                };
                let mut changed = 0;
                for row in 0..rows.len() {
                    let key = rows.get(row, 0)?;
                    let tenant = tenant_at.map_or(Ok(Datum::Null), |at| rows.get(row, at))?;
                    for field in &fields {
                        let old = rows.get(row, field.at)?;
                        let Datum::Text(stored) = &old else { continue };
                        let hashed = field.beside.map(|at| rows.get(row, at)).transpose()?;
                        if keys.is_current(stored) && !hashed.as_ref().is_some_and(Datum::is_null) {
                            continue;
                        }
                        let text = keys.open(&field.column, &tenant, &key, &old)?;
                        let mut values = vec![keys.seal(&field.column, &tenant, &key, &text)?];
                        if field.beside.is_some() {
                            values.push(keys.blind(&field.column, &tenant, &text)?);
                        }
                        values.push(key.clone());
                        values.push(old.clone());
                        changed += self.driver.run(&mut tx, &field.write, &values).await?.count();
                    }
                }
                let next = match rows.len() {
                    0 => None,
                    length => Some(rows.get(length - 1, 0)?),
                };
                Ok::<_, Fault>((rows.len(), next, changed))
            }
            .await;
            match block {
                Ok((read_rows, next, changed)) => {
                    writes.committing();
                    let done = self.driver.commit(tx).await;
                    writes.ended(&done);
                    done.map_err(|fault| self.log_fault(fault))?;
                    written += changed;
                    if i64::try_from(read_rows).unwrap_or(BLOCK) < BLOCK {
                        return Ok(written);
                    }
                    last = next;
                }
                Err(fault) => {
                    let _ = self.driver.rollback(tx).await;
                    return Err(self.log_fault(fault));
                }
            }
        }
    }
}
