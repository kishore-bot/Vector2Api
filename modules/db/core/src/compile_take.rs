//! Compiles `take`: free rows are picked, changed and given in one step.

use crate::check_plan::MAX_ROWS;
use crate::compile::{Build, Produced, Shape};
use crate::error::Res;
use crate::op::Op;
use crate::plan::Step;

pub(crate) fn take(b: &mut Build<'_>, index: usize, step: &Step) -> Res<()> {
    let Step::Take { model, wheres, order, limit, set } = step else {
        return Err(b.fail("internal: take expected"));
    };
    // The tenant and deleted rules are in the filter, as for every read and write.
    let filter = b.scope(*model, wheres)?;
    let limit = b.slot_of(limit)?;
    b.range_slot(limit, 1, MAX_ROWS, "limit");
    let mut puts = b.puts(*model, set)?;
    b.bump(*model, &mut puts)?;
    b.sort_puts(*model, &mut puts)?;
    let cols = b.needed[index].clone();
    let op = b.push_op(
        Op::Take {
            model: *model,
            fields: cols.clone(),
            filter,
            order: b.stored_order(*model, order)?,
            limit,
            set: puts,
        },
        Some(*model),
    );
    b.produced[index] = Some(Produced {
        op,
        column: 0,
        cols,
        shape: Shape::Many,
        cursor: Vec::new(),
    });
    Ok(())
}
