//! A locking `get`: whether its lock and its read may be ONE statement, and
//! whether the row is held already.
//!
//! Under READ COMMITTED a locking read that had to wait reads the newest version
//! of the row and checks `WHERE` again on it, so a change, a removal or another
//! tenant written meanwhile is seen. That holds for conditions on the row itself.
//! A subquery would still look with the old view, and the clock of the statement
//! would be the one from before the wait: with those, the lock stays a statement
//! of its own and the read comes after it.
//!
//! A `find` with a lock always stays two statements: its lock takes every row of
//! the filter, without the limit and in key order, and rows that start to match
//! while it waits are only seen by a later statement.

use crate::compile::Build;
use crate::model::ModelId;
use crate::op::{Filter, Op};

/// Whether only the locked row itself decides the filter.
pub(crate) fn of_the_row(filter: &Filter) -> bool {
    match filter {
        Filter::Compare { .. }
        | Filter::Same { .. }
        | Filter::Null { .. }
        | Filter::In { .. }
        | Filter::Contains { .. }
        | Filter::StartsWith { .. }
        | Filter::Search { .. } => true,
        Filter::Clock { .. } | Filter::InRows { .. } => false,
        Filter::All(items) | Filter::Any(items) => items.iter().all(of_the_row),
        Filter::Not(inner) => of_the_row(inner),
    }
}

/// Whether the rows of `filter` are locked already, with no write to their model
/// since: by a lock, or by a read that locks.
pub(crate) fn held(build: &Build<'_>, model: ModelId, filter: &Filter) -> bool {
    let last = build.last_write.get(usize::from(model.0)).copied().flatten();
    build.ops.iter().enumerate().any(|(index, known)| {
        let same = match known {
            Op::Lock { model: of, filter: rows } | Op::Select { model: of, filter: rows, lock: true, .. } => {
                *of == model && rows == filter
            }
            _ => false,
        };
        same && last.is_none_or(|write| write < index)
    })
}
