//! `set_many`: different values for many rows in one statement, all or none.
//! The rows are locked in the order of the key and counted first: one row that is
//! missing, deleted, of another tenant or hidden by a rule of `only` stops the call
//! before anything is written.

use crate::check_plan::MAX_SET;
use crate::compile::Build;
use crate::compile_after::Key;
use crate::datum::Datum;
use crate::driver::Fault;
use crate::error::Res;
use crate::failure::Failure;
use crate::model::{FieldId, Kind};
use crate::op::{Filter, Op, Slot};
use crate::plan::{Order, Step};
use crate::program::{Check, Need};

pub(crate) fn set_many(b: &mut Build<'_>, step: &Step) -> Res<()> {
    let Step::SetMany { model, wheres, each, key, set } = step else {
        return Err(b.fail("internal: set_many expected"));
    };
    let owner = b.model(*model)?;
    let each = b.source(each)?;
    b.item = Some(each);
    let kind = b.field(*model, owner.key)?.kind;
    let source = b.source(key)?;
    let keys = b.slot_for(source, Some(kind));
    b.open.checks.push(Check::Keys { slot: keys, max: MAX_SET, uuid: kind == Kind::Uuid });
    let mut written: Vec<(FieldId, Slot)> = Vec::with_capacity(set.len() + 1);
    written.push((owner.key, keys));
    for (field, value) in set {
        // Each value is a list here, so the kind of its items is checked at the
        // start (the row class) and by the arguments, never as one value.
        let source = b.source(value)?;
        let source = b.written(*model, *field, source, true)?;
        let kind = b.field(*model, *field)?.kind;
        let slot = b.slot_for(source, Some(kind));
        b.byte_limit(*model, *field, slot)?;
        written.push((*field, slot));
    }
    b.item = None;
    let owned = b.owned(&written[1..], *model, true)?;
    b.sort_new(*model, &mut written, true)?;
    b.seal_new(*model, &mut written, true)?;
    written.remove(0);

    if b.asks_after(*model, set.iter().map(|(field, _)| *field)) {
        b.written.push((*model, Key::Many(keys), None));
    }
    let filter = b.scope(*model, wheres)?;
    let of_keys = Filter::In { field: owner.key, slot: keys };
    let keyed = Filter::All(vec![filter.clone(), of_keys]);
    // As for `get(lock=True)`: the read takes the lock itself where nothing but the
    // row decides it. A rule that looks into another table needs the lock first.
    let mut locking = false;
    if b.habits.one_lock && crate::compile_lock::of_the_row(&keyed) {
        locking = !crate::compile_lock::held(b, *model, &keyed);
        b.locked(*model);
    } else {
        b.lock(*model, keyed.clone());
    }
    let limit = b.constant(Datum::Int(MAX_SET as i64));
    let found = b.push_op(
        Op::Select {
            model: *model,
            fields: vec![owner.key],
            filter: keyed,
            order: vec![Order { field: owner.key, down: false }],
            limit,
            lock: locking,
        },
        None,
    );
    let name = b.field_name(*model, owner.key)?;
    b.must(found, Need::AllOf(keys), Failure::Fault(Fault::Missing { field: name }));
    b.push_op(
        Op::UpdateMany { model: *model, filter, key: keys, set: written, owned, bump: owner.version },
        Some(*model),
    );
    Ok(())
}
