//! A program numbers its values over all its statements. A driver gets each
//! statement with its own numbers, from 0, and only those values: a statement
//! never has a place that it does not use.

use std::borrow::Cow;
use std::collections::BTreeSet;

use crate::datum::Datum;
use crate::op::{Filter, Op, Put, Slot};

/// One statement of a program as a driver sees it.
pub(crate) struct Statement {
    /// The statement, with its own numbers in place of the program's.
    pub(crate) op: Op,
    /// The program's number of each of its values, in rising order.
    slots: Box<[u16]>,
}

impl Statement {
    pub(crate) fn new(op: &Op) -> Self {
        let mut own = op.clone();
        let mut used = BTreeSet::new();
        each_slot(&mut own, &mut |slot| {
            used.insert(slot.0);
        });
        let slots: Box<[u16]> = used.into_iter().collect();
        each_slot(&mut own, &mut |slot| {
            // Every number was collected above, and there are no more than before.
            if let Ok(at) = slots.binary_search(&slot.0) {
                slot.0 = u16::try_from(at).unwrap_or(slot.0);
            }
        });
        Self { op: own, slots }
    }

    /// Several statements with one numbering over all of them: the values that
    /// go with them, and the statements as the driver gets them.
    pub(crate) fn together(ops: &[Op]) -> (Self, Box<[Op]>) {
        let mut own: Vec<Op> = ops.to_vec();
        let mut used = BTreeSet::new();
        for op in &mut own {
            each_slot(op, &mut |slot| {
                used.insert(slot.0);
            });
        }
        let slots: Box<[u16]> = used.into_iter().collect();
        for op in &mut own {
            each_slot(op, &mut |slot| {
                if let Ok(at) = slots.binary_search(&slot.0) {
                    slot.0 = u16::try_from(at).unwrap_or(slot.0);
                }
            });
        }
        // The text is never read: only its values are.
        let first = Op::Fixed { sql: "".into(), params: Vec::new(), columns: 0, writes: false };
        (Self { op: first, slots }, own.into_boxed_slice())
    }

    /// The values of this statement out of the values of the program.
    pub(crate) fn values<'v>(&self, all: &'v [Datum]) -> Cow<'v, [Datum]> {
        // The numbers are different, rise and are below `all.len()`: as many as
        // that means all of them, in place.
        if self.slots.len() == all.len() {
            return Cow::Borrowed(all);
        }
        self.slots
            .iter()
            .map(|slot| all.get(usize::from(*slot)).cloned().unwrap_or(Datum::Null))
            .collect()
    }
}

/// Every place of a statement that names a value.
fn each_slot(op: &mut Op, f: &mut dyn FnMut(&mut Slot)) {
    match op {
        Op::Fixed { params, .. } => params.iter_mut().for_each(f),
        Op::Select { filter, limit, .. } | Op::Group { filter, limit, .. } => {
            in_filter(filter, f);
            f(limit);
        }
        Op::Lock { filter, .. } | Op::Delete { filter, .. } => in_filter(filter, f),
        Op::Counts { filter, marks, .. } => {
            in_filter(filter, f);
            marks.iter_mut().for_each(|mark| in_filter(mark, f));
        }
        Op::Page { filter, after, limit, .. } => {
            in_filter(filter, f);
            after.iter_mut().for_each(&mut *f);
            f(limit);
        }
        Op::Insert { values, owned, .. } => {
            values.iter_mut().for_each(|(_, put)| in_put(put, f));
            owned.iter_mut().for_each(|check| in_filter(&mut check.filter, f));
        }
        Op::InsertMany { values, owned, .. } => {
            values.iter_mut().for_each(|(_, slot)| f(slot));
            owned.iter_mut().for_each(|check| in_filter(&mut check.filter, f));
        }
        Op::Update { filter, set, owned, .. } => {
            in_filter(filter, f);
            set.iter_mut().for_each(|(_, put)| in_put(put, f));
            owned.iter_mut().for_each(|check| in_filter(&mut check.filter, f));
        }
        Op::UpdateMany { filter, key, set, owned, .. } => {
            in_filter(filter, f);
            f(key);
            set.iter_mut().for_each(|(_, slot)| f(slot));
            owned.iter_mut().for_each(|check| in_filter(&mut check.filter, f));
        }
        Op::Take { filter, limit, set, .. } => {
            in_filter(filter, f);
            f(limit);
            set.iter_mut().for_each(|(_, put)| in_put(put, f));
        }
        Op::Upsert { values, find, guard, set, owned, .. } => {
            values.iter_mut().for_each(|(_, put)| in_put(put, f));
            in_filter(find, f);
            in_filter(guard, f);
            set.iter_mut().for_each(|(_, put)| in_put(put, f));
            owned.iter_mut().for_each(|check| in_filter(&mut check.filter, f));
        }
    }
}

fn in_filter(filter: &mut Filter, f: &mut dyn FnMut(&mut Slot)) {
    match filter {
        Filter::Compare { slot, .. }
        | Filter::Same { slot, .. }
        | Filter::In { slot, .. }
        | Filter::Contains { slot, .. }
        | Filter::StartsWith { slot, .. }
        | Filter::Search { slot, .. } => f(slot),
        Filter::Clock { plus, .. } => {
            if let Some(slot) = plus {
                f(slot);
            }
        }
        Filter::Null { .. } => {}
        Filter::InRows { filter, .. } | Filter::Not(filter) => in_filter(filter, f),
        Filter::All(items) | Filter::Any(items) => items.iter_mut().for_each(|item| in_filter(item, f)),
    }
}

fn in_put(put: &mut Put, f: &mut dyn FnMut(&mut Slot)) {
    match put {
        Put::Slot(slot) => f(slot),
        Put::Column(_) | Put::Clock(None) => {}
        Put::Clock(Some(slot)) => f(slot),
        Put::Math { left, right, .. } => {
            in_put(left, f);
            in_put(right, f);
        }
    }
}
