//! The statements that write: add, change, remove and save.

use crate::compile::{Build, Produced, Shape};
use crate::compile::slots_of;
use crate::datum::Datum;
use crate::op::{Filter, Op, Put, Slot};
use crate::error::Res;
use crate::driver::Fault;
use crate::failure::Failure;
use crate::model::{FieldId, Kind, Made, ModelId};
use crate::plan::{Sign, Step, Value};
use crate::compile_after::{key_in, Key};
use crate::program::{column_of, Need, Source};
use crate::compile_step::and_wheres;

pub(crate) fn add(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Add { model, values, each } = step else {
        return Err(b.fail("internal: add expected"));
    };
    let many = each.is_some();
    let each_src = each.as_ref().map(|value| b.source(value)).transpose()?;
    let like = each_src.as_ref().map(|src| b.slot(src.clone()));
    b.item = each_src;
    let mut written: Vec<(FieldId, Slot)> = Vec::with_capacity(values.len() + 2);
    let mut clocks: Vec<(FieldId, Put)> = Vec::new();
    for (field, value) in values {
        // Never with `each=`: the checks refuse it, and a list holds values only.
        if let Value::Clock(plus) = value
            && !many
        {
            clocks.push((*field, Put::Clock(b.seconds(plus.as_deref())?)));
            continue;
        }
        let is_item = matches!(value, Value::Item { .. });
        let src = b.source(value)?;
        let src = b.written(*model, *field, src, is_item)?;
        let kind = b.field(*model, *field)?.kind;
        let slot = b.lift(src, if is_item { None } else { like }, Some(kind));
        b.byte_limit(*model, *field, slot)?;
        written.push((*field, slot));
    }
    b.item = None;
    let given: Vec<FieldId> = clocks.iter().map(|(field, _)| *field).collect();
    complete_row(b, index, *model, &mut written, like, &given)?;
    let owned = b.owned(&written, *model, many)?;
    b.sort_new(*model, &mut written, many)?;
    b.seal_new(*model, &mut written, many)?;
    let mut give = b.needed[index].clone();
    // The rows are found again by a key that is made here, else by the one that the
    // database gives back: a key from the code may be empty.
    let owner = b.model(*model)?;
    let asked = b.asks_new(*model);
    let made = b.field(*model, owner.key)?;
    let made = if made.made == Some(Made::Key) && made.kind == Kind::Uuid {
        written.iter().find(|(field, _)| *field == owner.key).map(|(_, slot)| *slot)
    } else {
        None
    };
    if asked && made.is_none() && !give.contains(&owner.key) {
        give.push(owner.key);
    }
    let (op, shape) = if many {
        (
            Op::InsertMany {
                model: *model,
                values: written,
                owned,
                give: give.clone(),
            },
            Shape::Many,
        )
    } else {
        (
            Op::Insert {
                model: *model,
                values: written.iter().map(|(field, slot)| (*field, Put::Slot(*slot))).chain(clocks).collect(),
                owned,
                give: give.clone(),
            },
            Shape::One,
        )
    };
    let at = b.push_op(op, Some(*model));
    if asked {
        let key = match made {
            Some(slot) if many => Key::Many(slot),
            Some(slot) => Key::One(slot),
            None => {
                let column = column_of(&give, owner.key).ok_or_else(|| b.fail("internal: a new row gives no key"))?;
                Key::Given { op: at, column, many }
            }
        };
        b.written.push((*model, key, None));
    }
    b.produced[index] = Some(Produced {
        op: at,
        column: 0,
        cols: give,
        shape,
        cursor: Vec::new(),
    });
    Ok(())
}

/// Adds what a new row needs beside the values of the code: a made UUID key, the
/// version, made times, defaults and the tenant. `given` are fields that the code
/// writes in another form (the database clock), so nothing else fills them.
pub(crate) fn complete_row(
    b: &mut Build<'_>,
    index: usize,
    model: ModelId,
    written: &mut Vec<(FieldId, Slot)>,
    like: Option<Slot>,
    given: &[FieldId],
) -> Res<()> {
    let owner = b.model(model)?;
    // A UUID key is made here, the same for every database. A key that the code
    // gives stays; only an empty one is made.
    let key = b.field(model, owner.key)?;
    if key.made == Some(Made::Key) && key.kind == Kind::Uuid {
        let at = written.iter().position(|(field, _)| *field == owner.key);
        let given = at.map(|at| written[at].1);
        let step = u16::try_from(index).map_err(|_| b.fail("internal: too many steps"))?;
        let slot = b.slot(Source::NewKey { step, given, like });
        match at {
            Some(at) => written[at].1 = slot,
            None => written.push((owner.key, slot)),
        }
    }
    // The engine's own values: the version starts at 1, a made time is now, and
    // a default is used when the code gives nothing.
    for (index_field, field) in owner.fields.iter().enumerate() {
        let id = FieldId(index_field as u16);
        if given.contains(&id) || written.iter().any(|(known, _)| *known == id) {
            continue;
        }
        let src = if Some(id) == owner.version || field.made == Some(Made::Version) {
            Source::Const(Datum::Int(1))
        } else if field.made == Some(Made::Now) {
            Source::Now
        } else if let Some(default) = &field.default {
            Source::Const(default.clone())
        } else {
            continue;
        };
        let slot = b.lift(src, like, Some(field.kind));
        written.push((id, slot));
    }
    if let Some(tenant) = owner.tenant {
        b.tenant_used = true;
        // No kind: the tenant of the conditions is the same value.
        let slot = b.lift(Source::Tenant, like, None);
        written.push((tenant, slot));
    }
    Ok(())
}

/// What a later step reads of a write: the number of rows it changed.
fn changed(b: &mut Build<'_>, index: usize, op: usize) {
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols: Vec::new(),
        shape: Shape::Changed,
        cursor: Vec::new(),
    });
}

pub(crate) fn change(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Change { model, wheres, set } = step else {
        return Err(b.fail("internal: change expected"));
    };
    let filter = b.scope(*model, wheres)?;
    let mut puts = b.puts(*model, set)?;
    b.bump(*model, &mut puts)?;
    let owned = b.owned(&slots_of(&puts), *model, false)?;
    if b.seals(*model, set.iter().map(|(field, _)| *field))? {
        let row = b.key_of_change(*model, wheres)?;
        b.seal_puts(*model, &mut puts, row)?;
    }
    b.sort_puts(*model, &mut puts)?;
    let mut named = None;
    if b.asks_after(*model, set.iter().map(|(field, _)| *field)) {
        // `restrict` refuses a change that names no row.
        let key = b.model(*model)?.key;
        let value = key_in(wheres, key).ok_or_else(|| b.fail("internal: a ruled change names no row"))?;
        named = Some(b.field_slot(*model, key, value)?);
    }
    // A change locks its rows first, so two requests lock the same rows in the
    // same order (the lock is the same as the one a read takes).
    b.lock(*model, filter.clone());
    let op = b.push_op(
        Op::Update {
            model: *model,
            filter,
            set: puts,
            owned,
            give: Vec::new(),
        },
        Some(*model),
    );
    if let Some(slot) = named {
        b.written.push((*model, Key::One(slot), Some(op)));
    }
    changed(b, index, op);
    Ok(())
}

/// Removes mark the rows deleted when the model has a deleted field; otherwise
/// the rows are deleted.
pub(crate) fn remove(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Remove { model, wheres } = step else {
        return Err(b.fail("internal: remove expected"));
    };
    let filter = b.scope(*model, wheres)?;
    b.lock(*model, filter.clone());
    let op = match b.model(*model)?.deleted {
        Some(deleted) => {
            let src = if b.field(*model, deleted)?.kind == Kind::Time {
                Source::Now
            } else {
                Source::Const(Datum::Bool(true))
            };
            let slot = b.slot(src);
            let mut puts = vec![(deleted, Put::Slot(slot))];
            b.bump(*model, &mut puts)?;
            b.push_op(
                Op::Update {
                    model: *model,
                    filter,
                    set: puts,
                    owned: Vec::new(),
                    give: Vec::new(),
                },
                Some(*model),
            )
        }
        None => b.push_op(Op::Delete { model: *model, filter }, Some(*model)),
    };
    changed(b, index, op);
    Ok(())
}

/// A save: with a version, it locks the row, checks that the row is there and
/// that its version is the one given, and then writes. Without one, the update
/// itself says whether the row was there.
pub(crate) fn save(b: &mut Build<'_>, step: &Step) -> Res<()> {
    let Step::Save { model, key, wheres, set, version } = step else {
        return Err(b.fail("internal: save expected"));
    };
    let owner = b.model(*model)?;
    let key_slot = b.field_slot(*model, owner.key, key)?;
    let mut parts = b.base(*model)?;
    parts.push(Filter::Compare {
        field: owner.key,
        sign: Sign::Equal,
        slot: key_slot,
    });
    // In the key filter and not in the version mark: a row outside is not found.
    and_wheres(b, &mut parts, wheres)?;
    let key_filter = Filter::All(parts);
    let mut puts = b.puts(*model, set)?;
    b.bump(*model, &mut puts)?;
    let owned = b.owned(&slots_of(&puts), *model, false)?;
    b.seal_puts(*model, &mut puts, key_slot)?;
    b.sort_puts(*model, &mut puts)?;
    let key_name = b.field_name(*model, owner.key)?;
    if b.asks_after(*model, set.iter().map(|(field, _)| *field)) {
        // A row that is not there, or hidden, has ended the call before.
        b.written.push((*model, Key::One(key_slot), None));
    }
    match version {
        Some(value) => {
            let Some(version_field) = owner.version else {
                return Err(b.fail("save with a version needs a version field on the model"));
            };
            let version_slot = b.slot_of(value)?;
            b.lock(*model, key_filter.clone());
            let counts = b.push_op(
                Op::Counts {
                    model: *model,
                    filter: key_filter.clone(),
                    marks: vec![
                        Filter::All(Vec::new()),
                        Filter::Compare {
                            field: version_field,
                            sign: Sign::Equal,
                            slot: version_slot,
                        },
                    ],
                },
                None,
            );
            b.expect(counts, Need::Positive { column: 0 }, Failure::Fault(Fault::Missing { field: key_name }));
            b.expect(
                counts,
                Need::Positive { column: 1 },
                Failure::Fault(Fault::Taken {
                    rule: format!("{}.version", owner.name),
                }),
            );
            b.close();
            b.push_op(
                Op::Update {
                    model: *model,
                    filter: key_filter,
                    set: puts,
                    owned,
                    give: Vec::new(),
                },
                Some(*model),
            );
        }
        None => {
            let op = b.push_op(
                Op::Update {
                    model: *model,
                    filter: key_filter,
                    set: puts,
                    owned,
                    give: Vec::new(),
                },
                Some(*model),
            );
            b.must(op, Need::Changed, Failure::Fault(Fault::Missing { field: key_name }));
        }
    }
    Ok(())
}
