//! The keys of the rows that are there already: `migrate` makes the key of every
//! `Sorted()` text again and writes it where it differs, a block of rows in each
//! transaction. So it fills a new column, and repairs what another program wrote.
//! A text that changed in between is left as it is: its writer wrote its key.

use crate::datum::Datum;
use crate::db::Db;
use crate::driver::{Begin, Driver, Fault, Rows};
use crate::failure::Failure;
use crate::fill::sort_key;
use crate::model::{FieldId, Model, ModelId};
use crate::op::{Filter, Op, Put, Slot};
use crate::plan::{Order, Sign};
use crate::retry::Pause;

/// Rows of one transaction.
const BLOCK: i64 = 200;

/// One sorted field with the statements that write its key.
struct Field<D: Driver> {
    /// The places of the text and of its key in a row that was read.
    at: usize,
    beside: usize,
    /// `[new key, row key, text]`, only if the text is still the one read.
    of_text: D::Prepared,
    /// `[new key, row key]`, only if there is still no text.
    of_none: D::Prepared,
}

impl<D: Driver, P: Pause> Db<D, P> {
    /// Writes the sort key of every row where it is not the key of its text.
    ///
    /// # Errors
    /// The database failed. The blocks before it stay written, so the command can
    /// be run again.
    pub async fn fill_sorted(&self) -> Result<(), Failure> {
        let sorted = |model: &Model| (0..model.fields.len()).any(|at| model.sorted_of(field_id(at)).is_some());
        // Row security gives a command without a tenant no row of a tenant: a
        // fill would do nothing and look done.
        if self.own
            && self.driver.tenant_scoped()
            && self.catalog.models.iter().any(|model| model.tenant.is_some() && sorted(model))
        {
            return Err(Failure::refused(
                "E_FORBIDDEN",
                "filling the sort keys across tenants needs privileged maintenance with row security",
            ));
        }
        for (number, model) in self.catalog.models.iter().enumerate() {
            if sorted(model) {
                let id = ModelId(u16::try_from(number).unwrap_or(u16::MAX));
                self.fill_model(id, model).await?;
            }
        }
        Ok(())
    }

    async fn fill_model(&self, id: ModelId, model: &Model) -> Result<(), Failure> {
        let prepare = |op: &Op| {
            self.driver
                .prepare(&self.catalog, op)
                .map_err(|why| self.log_fault(Fault::Broken(format!("sort keys of {}: {why}", model.name))))
        };
        // A row that is read: the key, then each text and its sort key.
        let mut read = vec![model.key];
        let mut fields: Vec<Field<D>> = Vec::new();
        for number in 0..model.fields.len() {
            let field = field_id(number);
            let Some(hidden) = model.sorted_of(field) else { continue };
            let at = read.len();
            read.push(field);
            read.push(hidden);
            let write = |same: Filter| {
                let row = Filter::Compare { field: model.key, sign: Sign::Equal, slot: Slot(1) };
                prepare(&Op::Update {
                    model: id,
                    filter: Filter::All(vec![row, same]),
                    set: vec![(hidden, Put::Slot(Slot(0)))],
                    owned: Vec::new(),
                    give: Vec::new(),
                })
            };
            let of_text = write(Filter::Compare { field, sign: Sign::Equal, slot: Slot(2) })?;
            let of_none = write(Filter::Null { field, empty: true })?;
            fields.push(Field { at, beside: at + 1, of_text, of_none });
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
        loop {
            // Pages of any model may be kept in their old order.
            let mut writes = self.cache.writing_all();
            let mut tx = self.driver.begin(begin).await.map_err(|fault| self.log_fault(fault))?;
            let block = async {
                let rows = match &last {
                    None => self.driver.run(&mut tx, &first, &[Datum::Int(BLOCK)]).await?,
                    Some(key) => self.driver.run(&mut tx, &later, &[key.clone(), Datum::Int(BLOCK)]).await?,
                };
                for row in 0..rows.len() {
                    let key = rows.get(row, 0)?;
                    for field in &fields {
                        let text = rows.get(row, field.at)?;
                        let wanted = sort_key(&text)?;
                        if rows.get(row, field.beside)? == wanted {
                            continue;
                        }
                        if text.is_null() {
                            self.driver.run(&mut tx, &field.of_none, &[wanted, key.clone()]).await?;
                        } else {
                            self.driver.run(&mut tx, &field.of_text, &[wanted, key.clone(), text]).await?;
                        }
                    }
                }
                let next = match rows.len() {
                    0 => None,
                    length => Some(rows.get(length - 1, 0)?),
                };
                Ok::<_, Fault>((rows.len(), next))
            }
            .await;
            match block {
                Ok((read_rows, next)) => {
                    writes.committing();
                    let done = self.driver.commit(tx).await;
                    writes.ended(&done);
                    done.map_err(|fault| self.log_fault(fault))?;
                    if i64::try_from(read_rows).unwrap_or(BLOCK) < BLOCK {
                        return Ok(());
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

fn field_id(number: usize) -> FieldId {
    FieldId(u16::try_from(number).unwrap_or(u16::MAX))
}
