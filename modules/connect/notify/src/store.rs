//! The tables and functions. The database module filters every row by tenant.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, change, count, find, put, remove};

pub(crate) const PREFS: &str = "v2_notify_prefs";
pub(crate) const NOTICES: &str = "v2_notify_notices";

pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const USER: Col = Col::text("user_id");
pub(crate) const KIND: Col = Col::text("kind");
pub(crate) const WAYS: Col = Col::text("ways");
pub(crate) const KEY: Col = Col::text("dedupe");
pub(crate) const TITLE: Col = Col::text("title");
pub(crate) const BODY: Col = Col::text("body");
/// Whether the website shows it: the way "site".
pub(crate) const SHOWN: Col = Col::bool("shown");
pub(crate) const SEEN: Col = Col::bool("seen");
pub(crate) const MADE: Col = Col::time("made");

pub(crate) const CHOOSE: Fun = Fun("choose");
pub(crate) const CHOICE: Fun = Fun("choice");
pub(crate) const FOUND: Fun = Fun("found");
pub(crate) const RECENT: Fun = Fun("recent");
pub(crate) const KEEP: Fun = Fun("keep");
pub(crate) const INBOX: Fun = Fun("inbox");
pub(crate) const READ: Fun = Fun("read");
/// Over one tenant at a time, as each call is.
pub(crate) const CLEAN: Fun = Fun("clean");

const A_USER: Arg = Arg::of("user", USER);
const A_KIND: Arg = Arg::of("kind", KIND);
const A_WAYS: Arg = Arg::of("ways", WAYS);
const A_KEY: Arg = Arg::of("key", KEY);
const A_ID: Arg = Arg::of("id", ID);
const A_TITLE: Arg = Arg::of("title", TITLE);
const A_BODY: Arg = Arg::of("body", BODY);
const A_SHOWN: Arg = Arg::of("shown", SHOWN);
const A_TIME: Arg = Arg::of("time", MADE);
const A_MANY: Arg = Arg::int("many");

pub(crate) fn tables() -> [Table; 2] {
    let prefs = Table::new(PREFS, Tenant::Column(TENANT))
        .key(ID)
        .column(USER)
        .column(KIND)
        .column(WAYS)
        .unique(&[USER, KIND]);
    let notices = Table::new(NOTICES, Tenant::Column(TENANT))
        .key(ID)
        .column(USER)
        .column(KIND)
        .column(KEY)
        .column(TITLE)
        .column(BODY)
        .column(SHOWN)
        .column(SEEN)
        .made_now(MADE)
        .unique(&[USER, KEY])
        .index(&[USER, MADE]);
    [prefs, notices]
}

pub(crate) fn functions() -> Vec<Function> {
    let mut all = vec![
        Function::new(CHOOSE, &[A_ID, A_USER, A_KIND, A_WAYS])
            .then(
                put(PREFS, &[USER, KIND])
                    .set(ID.set(A_ID))
                    .set(USER.set(A_USER))
                    .set(KIND.set(A_KIND))
                    .set(WAYS.set(A_WAYS))
                    .update(WAYS.set(A_WAYS)),
            )
            .gives(&[ID]),
        Function::new(CHOICE, &[A_USER, A_KIND])
            .then(find(PREFS).when(USER.eq(A_USER)).when(KIND.eq(A_KIND)).limit(1))
            .gives(&[WAYS]),
        Function::new(FOUND, &[A_USER, A_KEY])
            .then(find(NOTICES).when(USER.eq(A_USER)).when(KEY.eq(A_KEY)).limit(1))
            .gives(&[ID]),
        Function::new(RECENT, &[A_USER, A_TIME])
            .then(count(NOTICES).when(USER.eq(A_USER)).when(MADE.gt(A_TIME)))
            .gives_count(),
        Function::new(KEEP, &[A_ID, A_USER, A_KIND, A_KEY, A_TITLE, A_BODY, A_SHOWN])
            .then(
                put(NOTICES, &[USER, KEY])
                    .set(ID.set(A_ID))
                    .set(USER.set(A_USER))
                    .set(KIND.set(A_KIND))
                    .set(KEY.set(A_KEY))
                    .set(TITLE.set(A_TITLE))
                    .set(BODY.set(A_BODY))
                    .set(SHOWN.set(A_SHOWN))
                    .set(SEEN.set(false)),
            )
            .gives(&[ID]),
        Function::new(INBOX, &[A_USER, A_MANY])
            .then(find(NOTICES).when(USER.eq(A_USER)).when(SHOWN.eq(true)).by(MADE.desc()).limit(A_MANY))
            .gives(&[ID, KIND, TITLE, BODY, SEEN, MADE]),
        Function::new(READ, &[A_USER, A_ID])
            .then(change(NOTICES).when(USER.eq(A_USER)).when(ID.eq(A_ID)).set(SEEN.set(true)))
            .gives_count(),
        Function::new(CLEAN, &[A_USER, A_TIME])
            .then(remove(NOTICES).when(USER.eq(A_USER)).when(MADE.lt(A_TIME)))
            .gives_count(),
    ];
    all.extend(crate::person::functions());
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
        let made = v2_db_use::Schema::new("notify", &super::tables(), &super::functions());
        assert!(made.is_ok(), "{:?}", made.err());
    }
}
