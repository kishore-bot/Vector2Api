//! Compiles each step into statements. Every read and write goes through the
//! rules of `compile_value` (tenant, deleted, owned), so no step can skip them.

use crate::check_plan::MAX_ROWS;
use crate::compile::{default_cap, default_limit, too_many, Build, Produced, Shape};
use crate::datum::Datum;
use crate::op::{Filter, Op, Slot};
use crate::error::Res;
use crate::driver::Fault;
use crate::failure::Failure;
use crate::model::ModelId;
use crate::plan::{Sign, Step, Value};
use crate::program::Need;
pub(crate) use crate::compile_write::complete_row;
pub use crate::compile_reply::reply;

/// Compiles one step. `index` is its place in the plan.
pub fn step(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    b.model_now = model_of(step);
    match step {
        Step::Get { .. } => get(b, index, step),
        Step::Find { .. } => find(b, index, step),
        Step::Count { .. } => count(b, index, step),
        Step::Add { .. } => crate::compile_write::add(b, index, step),
        Step::Change { .. } => crate::compile_write::change(b, index, step),
        Step::Remove { .. } => crate::compile_write::remove(b, index, step),
        Step::Save { .. } => crate::compile_write::save(b, step),
        Step::Check { .. } => crate::compile_gate::check(b, step),
        Step::SetMany { .. } => crate::compile_set_many::set_many(b, step),
        Step::Group { .. } => crate::compile_reply::group(b, index, step),
        Step::Page { .. } => crate::compile_reply::page(b, index, step),
        Step::Take { .. } => crate::compile_take::take(b, index, step),
        Step::Put { .. } => crate::compile_put::put(b, index, step),
    }
}

/// The model that a step works on. A check works on no model.
pub(crate) fn model_of(step: &Step) -> Option<ModelId> {
    match step {
        Step::Get { model, .. }
        | Step::Find { model, .. }
        | Step::Count { model, .. }
        | Step::Add { model, .. }
        | Step::Change { model, .. }
        | Step::Remove { model, .. }
        | Step::Save { model, .. }
        | Step::Group { model, .. }
        | Step::Page { model, .. }
        | Step::Take { model, .. }
        | Step::Put { model, .. }
        | Step::SetMany { model, .. } => Some(*model),
        Step::Check { .. } => None,
    }
}

fn get(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Get { model, key, wheres, lock } = step else {
        return Err(b.fail("internal: get expected"));
    };
    let owner = b.model(*model)?;
    let key_slot = b.field_slot(*model, owner.key, key)?;
    let mut parts = b.base(*model)?;
    parts.push(Filter::Compare {
        field: owner.key,
        sign: Sign::Equal,
        slot: key_slot,
    });
    and_wheres(b, &mut parts, wheres)?;
    let filter = Filter::All(parts);
    // The read takes the lock itself, where nothing but the row decides it.
    let mut locking = false;
    if *lock {
        if b.habits.one_lock && crate::compile_lock::of_the_row(&filter) {
            locking = !crate::compile_lock::held(b, *model, &filter);
            b.locked(*model);
        } else {
            b.lock(*model, filter.clone());
        }
    }
    let cols = b.needed[index].clone();
    let limit = b.constant(Datum::Int(1));
    let op = b.push_op(
        Op::Select {
            model: *model,
            fields: cols.clone(),
            filter,
            order: Vec::new(),
            limit,
            lock: locking,
        },
        None,
    );
    let key_name = b.field_name(*model, owner.key)?;
    b.must(op, Need::Rows, Failure::Fault(Fault::Missing { field: key_name }));
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::One,
        cursor: Vec::new(),
    });
    Ok(())
}

/// Adds the conditions of a `get` or a `save`, which only rules of `only` give.
pub(crate) fn and_wheres(b: &mut Build<'_>, parts: &mut Vec<Filter>, wheres: &[crate::plan::Cond]) -> Res<()> {
    for cond in wheres {
        parts.extend(b.filter(cond)?);
    }
    Ok(())
}

fn find(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Find { model, wheres, order, limit, lock } = step else {
        return Err(b.fail("internal: find expected"));
    };
    let filter = b.scope(*model, wheres)?;
    if *lock {
        b.lock(*model, filter.clone());
    }
    let (limit_slot, cap) = row_limit(b, limit.as_ref())?;
    let cols = b.needed[index].clone();
    let op = b.push_op(
        Op::Select {
            model: *model,
            fields: cols.clone(),
            filter,
            order: b.stored_order(*model, order)?,
            limit: limit_slot,
            lock: false,
        },
        None,
    );
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::Many,
        cursor: Vec::new(),
    });
    if let Some(cap) = cap {
        b.must(op, Need::AtMost(cap), too_many(cap));
    }
    Ok(())
}

/// A read without a limit gets the default one. Its cap is checked afterwards.
pub(crate) fn row_limit(b: &mut Build<'_>, limit: Option<&Value>) -> Res<(Slot, Option<usize>)> {
    match limit {
        Some(value) => {
            let slot = b.slot_of(value)?;
            // A number written in the plan is checked at startup (`check_plan`).
            if !matches!(value, Value::Const(_)) {
                b.range_slot(slot, 1, MAX_ROWS, "limit");
            }
            Ok((slot, None))
        }
        None => Ok((b.constant(Datum::Int(default_limit())), Some(default_cap()))),
    }
}

/// A count joins the counts over the same rows in the open trip, if no write came
/// between them, also none to another model: it can remove rows of this one by a link,
/// and a condition can look into it. Then all of them are one statement.
fn count(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Count { model, wheres } = step else {
        return Err(b.fail("internal: count expected"));
    };
    let mut marks = Vec::with_capacity(wheres.len());
    for cond in wheres {
        if let Some(filter) = b.filter(cond)? {
            marks.push(filter);
        }
    }
    let mark = Filter::All(marks);
    let slot = usize::from(model.0);
    let written = b.last_write.iter().flatten().copied().max();
    let joinable = b
        .counts
        .get(slot)
        .copied()
        .flatten()
        .filter(|op| b.op_trip[*op] == b.trips.len() && written.is_none_or(|write| write < *op));
    let (op, column) = match joinable {
        Some(op) => {
            let message = b.fail("internal: a joined count is not a count");
            match &mut b.ops[op] {
                Op::Counts { marks, .. } => {
                    marks.push(mark);
                    let column = u16::try_from(marks.len() - 1).unwrap_or(u16::MAX);
                    (op, column)
                }
                _ => return Err(message),
            }
        }
        None => {
            let base = b.base(*model)?;
            let op = b.push_op(
                Op::Counts {
                    model: *model,
                    filter: Filter::All(base),
                    marks: vec![mark],
                },
                None,
            );
            if let Some(entry) = b.counts.get_mut(slot) {
                *entry = Some(op);
            }
            (op, 0)
        }
    };
    b.produced[index] = Some(Produced {
        op,
        column,
        cols: Vec::new(),
        shape: Shape::Count,
        cursor: Vec::new(),
    });
    Ok(())
}
