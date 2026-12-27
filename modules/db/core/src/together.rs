//! The reads of one trip as ONE statement, for a database that can (`load`, or
//! any plan that reads several lists and numbers). Made once per variant.

use std::ops::Range;
use std::sync::OnceLock;

use crate::driver::Driver;
use crate::own_values::Statement;
use crate::op::Op;
use crate::program::Program;

/// The statements that may be one: the only trip with statements of a program
/// that writes and locks nothing, when each of them reads rows or counts.
pub(crate) struct Together<D: Driver> {
    /// Their places in `program.ops`.
    pub(crate) ops: Range<usize>,
    /// All of them, with one numbering of their values.
    pub(crate) statement: Statement,
    rest: Box<[Op]>,
    /// Made on the first use; None inside when the database cannot.
    prepared: OnceLock<Option<D::Prepared>>,
}

impl<D: Driver> Together<D> {
    pub(crate) fn of(program: &Program) -> Option<Self> {
        if program.writes {
            return None;
        }
        let mut with_ops = program.trips.iter().filter(|trip| !trip.ops.is_empty());
        let ops = with_ops.next()?.ops.clone();
        if with_ops.next().is_some() || ops.len() < 2 {
            return None;
        }
        let found = program.ops.get(ops.clone())?;
        let plain = |op: &Op| matches!(op, Op::Select { lock: false, .. } | Op::Counts { .. });
        if !found.iter().all(plain) {
            return None;
        }
        let (statement, rest) = Statement::together(found);
        Some(Self { ops, statement, rest, prepared: OnceLock::new() })
    }

    pub(crate) fn prepared(&self, driver: &D, cat: &crate::model::Catalog) -> Option<&D::Prepared> {
        self.prepared
            .get_or_init(|| driver.prepare_together(cat, &self.rest))
            .as_ref()
    }
}
