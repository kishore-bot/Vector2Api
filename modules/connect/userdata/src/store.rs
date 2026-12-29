//! `v2_userdata_requests`: one row for each export and erase. It is the audit
//! record (who asked, the counts) and the state of a running erase.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, add, change, clock, clock_plus, find, page};

pub(crate) const REQUESTS: &str = "v2_userdata_requests";

pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const TENANT: Col = Col::text("tenant");
/// The user id while an erase runs; after it, and for an export, only its hash.
pub(crate) const PERSON: Col = Col::text("person");
/// Who asked; "self" when it was the person.
pub(crate) const ASKER: Col = Col::text("asker");
pub(crate) const KIND: Col = Col::text("kind");
pub(crate) const STATE: Col = Col::text("state");
pub(crate) const PLACE: Col = Col::text("place");
pub(crate) const AFTER: Col = Col::text("after_cursor").nullable();
pub(crate) const DIGEST: Col = Col::text("digest");
pub(crate) const REPORT: Col = Col::text("report");
pub(crate) const MADE: Col = Col::time("made");
/// When a run last moved.
pub(crate) const SEEN: Col = Col::time("seen");

pub(crate) const ADD: Fun = Fun("add");
pub(crate) const ONE: Fun = Fun("one");
pub(crate) const SAVE: Fun = Fun("save");
pub(crate) const GIVEN: Fun = Fun("given");
pub(crate) const END: Fun = Fun("end");
pub(crate) const HIDE: Fun = Fun("hide");
pub(crate) const RUNNING: Fun = Fun("running");

const A_ID: Arg = Arg::of("id", ID);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_PERSON: Arg = Arg::of("person", PERSON);
const A_HASH: Arg = Arg::of("hash", PERSON);
const A_ASKER: Arg = Arg::of("asker", ASKER);
const A_KIND: Arg = Arg::of("kind", KIND);
const A_STATE: Arg = Arg::of("state", STATE);
const A_PLACE: Arg = Arg::of("place", PLACE);
const A_AFTER: Arg = Arg::of("after", AFTER).optional();
const A_DIGEST: Arg = Arg::of("digest", DIGEST);
const A_REPORT: Arg = Arg::of("report", REPORT);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_BACK: Arg = Arg::int("back");

pub(crate) fn tables() -> [Table; 1] {
    [Table::new(REQUESTS, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(PERSON)
        .column(ASKER)
        .column(KIND)
        .column(STATE)
        .column(PLACE)
        .column(AFTER)
        .column(DIGEST)
        .column(REPORT)
        .made_now(MADE)
        .made_now(SEEN)
        .index(&[TENANT, PERSON])
        .index(&[STATE, MADE])]
}

pub(crate) fn functions() -> [Function; 7] {
    [
        Function::new(ADD, &[A_TENANT, A_PERSON, A_ASKER, A_KIND, A_STATE, A_DIGEST, A_REPORT])
            .then(
                add(REQUESTS)
                    .set(TENANT.set(A_TENANT))
                    .set(PERSON.set(A_PERSON))
                    .set(ASKER.set(A_ASKER))
                    .set(KIND.set(A_KIND))
                    .set(STATE.set(A_STATE))
                    .set(PLACE.set(""))
                    .set(DIGEST.set(A_DIGEST))
                    .set(REPORT.set(A_REPORT)),
            )
            .gives(&[ID]),
        Function::new(ONE, &[A_ID])
            .then(find(REQUESTS).when(ID.eq(A_ID)).limit(1))
            .gives(&[ID, TENANT, PERSON, ASKER, KIND, STATE, PLACE, AFTER, REPORT]),
        // Only a run that still runs moves.
        Function::new(SAVE, &[A_ID, A_PLACE, A_AFTER, A_REPORT])
            .then(
                change(REQUESTS)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq("running"))
                    .set(PLACE.set(A_PLACE))
                    .set(AFTER.set(A_AFTER))
                    .set(REPORT.set(A_REPORT))
                    .set(SEEN.set(clock())),
            )
            .gives_count(),
        // The counts of an export, block by block.
        Function::new(GIVEN, &[A_ID, A_REPORT])
            .then(
                change(REQUESTS)
                    .when(ID.eq(A_ID))
                    .when(KIND.eq("export"))
                    .set(REPORT.set(A_REPORT))
                    .set(SEEN.set(clock())),
            )
            .gives_count(),
        Function::new(END, &[A_ID, A_HASH, A_REPORT])
            .then(
                change(REQUESTS)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq("running"))
                    .set(STATE.set("done"))
                    .set(PERSON.set(A_HASH))
                    .set(AFTER.set(v2_db_use::none()))
                    .set(REPORT.set(A_REPORT)),
            )
            .gives_count(),
        // Older rows of this person forget the user id too.
        Function::new(HIDE, &[A_TENANT, A_PERSON, A_HASH])
            .then(
                change(REQUESTS)
                    .when(TENANT.eq(A_TENANT))
                    .when(PERSON.eq(A_PERSON))
                    .when(STATE.eq("done"))
                    .set(PERSON.set(A_HASH)),
            )
            .gives_count(),
        // `back` is 0 or below: the runs that did not move for that long.
        Function::new(RUNNING, &[A_BACK, A_CURSOR])
            .then(page(REQUESTS, 100, A_CURSOR).when(STATE.eq("running")).when(SEEN.lt(clock_plus(A_BACK))).by(ID.asc()))
            .gives(&[ID, TENANT]),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
        let made = v2_db_use::Schema::new("userdata", &super::tables(), &super::functions());
        assert!(made.is_ok(), "{:?}", made.err());
    }
}
