//! The step that brings the hidden column of `Sorted()` to a table that is there:
//! a person reads it, and `migrate` fills the column after it.

use v2_db::model::SORTED;

use crate::step::{Risk, Step};

/// `step` adds `column` to `table`; `has` says whether the table has a column.
pub(crate) fn added(step: Step, table: &str, column: &str, has: impl Fn(&str) -> bool) -> Step {
    match column.strip_suffix(SORTED).filter(|base| has(base)) {
        Some(base) => reviewed(step, table, base),
        None => step,
    }
}

/// The same where a database has no columns, only indexes: `fields` are the
/// names of an index with its words, such as `tenant_id:1,title_sorted1:1`.
pub(crate) fn indexed(step: Step, table: &str, fields: &str) -> Step {
    match fields.split([',', ':']).find_map(|name| name.strip_suffix(SORTED)) {
        Some(base) => reviewed(step, table, base),
        None => step,
    }
}

fn reviewed(mut step: Step, table: &str, column: &str) -> Step {
    step.risk = Risk::Review;
    step.reason = format!(
        "{table}.{column}: sorted as people do. Adds a hidden column and its index, and fills it for the old rows."
    );
    step
}
