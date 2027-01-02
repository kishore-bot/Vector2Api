//! Compiles `put`: the row of `values`, and what picks and changes the row that
//! is there already. The new row is filled like the row of an `add`.

use crate::compile::{Build, Produced, Shape};
use crate::compile_step::complete_row;
use crate::error::Res;
use crate::model::{FieldId, ModelId};
use crate::op::{Filter, Op, Put, Slot};
use crate::plan::{Sign, Step, Value};

pub(crate) fn put(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Put { model, values, on, set } = step else {
        return Err(b.fail("internal: put expected"));
    };
    let mut plain: Vec<(FieldId, Slot)> = Vec::with_capacity(values.len() + 2);
    let mut clocks: Vec<(FieldId, Put)> = Vec::new();
    for (field, value) in values {
        if let Value::Clock(plus) = value {
            clocks.push((*field, Put::Clock(b.seconds(plus.as_deref())?)));
            continue;
        }
        let src = b.source(value)?;
        let src = b.written(*model, *field, src, false)?;
        let kind = b.field(*model, *field)?.kind;
        let slot = b.slot_for(src, Some(kind));
        b.byte_limit(*model, *field, slot)?;
        plain.push((*field, slot));
    }
    let given: Vec<FieldId> = clocks.iter().map(|(field, _)| *field).collect();
    complete_row(b, index, *model, &mut plain, None, &given)?;
    let owned = b.owned(&plain, *model, false)?;

    // The row that has the same values in `on`. `check_module` made sure that each
    // one is written and is never empty.
    let mut same = Vec::with_capacity(on.len());
    for field in on {
        let (_, slot) = plain
            .iter()
            .find(|(written, _)| written == field)
            .ok_or_else(|| b.fail("put: a field of on= has no value"))?;
        same.push(Filter::Compare {
            field: *field,
            sign: Sign::Equal,
            slot: *slot,
        });
    }
    let guard = Filter::All(b.base(*model)?);
    let conflict = conflict_of(b, *model, on)?;
    let mut puts = b.puts(*model, set)?;
    if !puts.is_empty() {
        b.bump(*model, &mut puts)?;
        b.sort_puts(*model, &mut puts)?;
    }
    // After `same` and `conflict`: the key of the text is no part of what picks the row.
    b.sort_new(*model, &mut plain, false)?;
    let mut row: Vec<(FieldId, Put)> = plain.iter().map(|(field, slot)| (*field, Put::Slot(*slot))).collect();
    row.append(&mut clocks);
    let cols = b.needed[index].clone();
    let op = b.push_op(
        Op::Upsert {
            model: *model,
            values: row,
            conflict,
            find: Filter::All(same),
            guard,
            set: puts,
            owned,
            give: cols.clone(),
        },
        Some(*model),
    );
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::Put,
        cursor: Vec::new(),
    });
    Ok(())
}

/// The columns of the unique rule that `on` names, as the migration makes it: the
/// tenant in front of a rule that counts for each tenant.
fn conflict_of(b: &Build<'_>, model: ModelId, on: &[FieldId]) -> Res<Vec<FieldId>> {
    let owner = b.model(model)?;
    let rule = crate::check_module::rule_of(owner, on)
        .ok_or_else(|| b.fail("put: on= names no key and no unique rule"))?;
    Ok(rule)
}
