//! The table of one broker: the ids that came in (and the event made of each) and
//! the ids that went out, so that neither is taken in twice.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, change, find, put, remove};

/// A fingerprint of tenant, source and id.
pub(crate) const ID: Col = Col::text("id");
/// The event that was made of the message; "" for a mark of a sent one.
pub(crate) const EVENT: Col = Col::text("event_id");
pub(crate) const MADE: Col = Col::time("made");

pub(crate) const REMEMBER: Fun = Fun("remember");
pub(crate) const LINK: Fun = Fun("link");
pub(crate) const SEEN: Fun = Fun("seen");
pub(crate) const CAME_AS: Fun = Fun("came_as");
pub(crate) const CLEAN: Fun = Fun("clean");

const A_ID: Arg = Arg::of("id", ID);
const A_EVENT: Arg = Arg::of("event_id", EVENT);
const A_BEFORE: Arg = Arg::of("before", MADE);

pub(crate) fn tables(name: &'static str) -> [Table; 1] {
    [Table::new(name, Tenant::NoTenant).key(ID).column(EVENT).made_now(MADE).index(&[EVENT]).index(&[MADE])]
}

pub(crate) fn functions(name: &'static str) -> Vec<Function> {
    vec![
        // Adds the id, or finds it: a second one waits for the first to commit.
        Function::new(REMEMBER, &[A_ID])
            .then(put(name, &[ID]).set(ID.set(A_ID)).set(EVENT.set("")))
            .gives(&[EVENT]),
        Function::new(LINK, &[A_ID, A_EVENT])
            .then(change(name).when(ID.eq(A_ID)).set(EVENT.set(A_EVENT)))
            .gives_count(),
        Function::new(SEEN, &[A_ID]).then(find(name).when(ID.eq(A_ID)).limit(1)).gives(&[ID]),
        Function::new(CAME_AS, &[A_EVENT]).then(find(name).when(EVENT.eq(A_EVENT)).limit(1)).gives(&[ID]),
        Function::new(CLEAN, &[A_BEFORE]).then(remove(name).when(MADE.lt(A_BEFORE))).gives_count(),
    ]
}
