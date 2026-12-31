//! Persistent plans use explicit namespace and tenant columns. Only refresh
//! reads the overrides of several tenants, and only within the app namespace.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, add, change, count, get, page, put, remove};

pub(crate) const MARKS: &str = "v2_flag_marks";
pub(crate) const FLAGS: &str = "v2_flag_overrides";
pub(crate) const EVENTS: &str = "v2_flag_audit";

pub(crate) const ID: Col = Col::text("id");
pub(crate) const NS: Col = Col::text("namespace");
pub(crate) const NUMBER: Col = Col::int("version");
pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const USER: Col = Col::text("user_id");
pub(crate) const NAME: Col = Col::text("flag");
pub(crate) const VALUE: Col = Col::int("percent");
pub(crate) const ACTOR: Col = Col::text("actor");
pub(crate) const AT: Col = Col::time("at");

pub(crate) const INIT: Fun = Fun("init");
pub(crate) const VERSION: Fun = Fun("version");
pub(crate) const BUMP: Fun = Fun("bump");
pub(crate) const OVERRIDES: Fun = Fun("overrides");
pub(crate) const EXISTS: Fun = Fun("exists");
pub(crate) const TOTAL: Fun = Fun("total");
pub(crate) const HELD: Fun = Fun("held");
pub(crate) const SET: Fun = Fun("set");
pub(crate) const CLEAR: Fun = Fun("clear");
pub(crate) const AUDIT: Fun = Fun("audit");

pub(crate) const A_NS: Arg = Arg::of("namespace", NS);
pub(crate) const A_TENANT: Arg = Arg::of("tenant", TENANT);
pub(crate) const A_USER: Arg = Arg::of("user", USER);
pub(crate) const CURSOR: Arg = Arg::text("cursor").optional();
pub(crate) const IDS: Arg = Arg::of("ids", ID).list();
const A_ID: Arg = Arg::of("id", ID);
const A_NAME: Arg = Arg::of("flag", NAME);
const A_VALUE: Arg = Arg::of("percent", VALUE);
const A_ACTOR: Arg = Arg::of("actor", ACTOR);

pub(crate) fn tables() -> [Table; 3] {
    [
        Table::new(MARKS, Tenant::NoTenant).key(NS).column(NUMBER),
        Table::new(FLAGS, Tenant::NoTenant).key(ID).column(NS).column(TENANT)
            .column(USER).column(NAME).column(VALUE).index(&[NS, TENANT, USER]),
        Table::new(EVENTS, Tenant::NoTenant).key(ID).column(NS).column(TENANT)
            .column(USER).column(NAME).column(VALUE).column(ACTOR).made_now(AT)
            .index(&[NS, TENANT, USER]).index(&[NS, TENANT, ACTOR]),
    ]
}

pub(crate) fn functions() -> Vec<Function> {
    let mut plans = vec![
        Function::new(INIT, &[A_NS])
            .then(put(MARKS, &[NS]).set(NS.set(A_NS)).set(NUMBER.set(0))),
        Function::new(VERSION, &[A_NS]).then(get(MARKS, A_NS)).gives(&[NUMBER]),
        Function::new(BUMP, &[A_NS])
            .then(change(MARKS).when(NS.eq(A_NS)).set(NUMBER.set(NUMBER.plus(1)))).gives_count(),
        Function::new(OVERRIDES, &[A_NS, CURSOR])
            .then(page(FLAGS, 200, CURSOR).when(NS.eq(A_NS)).by(ID.asc()))
            .gives(&[ID, TENANT, USER, NAME, VALUE]),
        Function::new(EXISTS, &[A_ID]).then(count(FLAGS).when(ID.eq(A_ID))).gives_count(),
        Function::new(TOTAL, &[A_NS]).then(count(FLAGS).when(NS.eq(A_NS))).gives_count(),
        Function::new(HELD, &[A_NS, A_TENANT])
            .then(count(FLAGS).when(NS.eq(A_NS)).when(TENANT.eq(A_TENANT))).gives_count(),
        Function::new(SET, &[A_ID, A_NS, A_TENANT, A_USER, A_NAME, A_VALUE])
            .then(put(FLAGS, &[ID]).set(ID.set(A_ID)).set(NS.set(A_NS)).set(TENANT.set(A_TENANT))
                .set(USER.set(A_USER)).set(NAME.set(A_NAME)).set(VALUE.set(A_VALUE))
                .update(VALUE.set(A_VALUE))),
        Function::new(CLEAR, &[A_ID]).then(remove(FLAGS).when(ID.eq(A_ID))).gives_count(),
        Function::new(AUDIT, &[A_ID, A_NS, A_TENANT, A_USER, A_NAME, A_ACTOR, A_VALUE])
            .then(add(EVENTS).set(ID.set(A_ID)).set(NS.set(A_NS)).set(TENANT.set(A_TENANT))
                .set(USER.set(A_USER)).set(NAME.set(A_NAME)).set(ACTOR.set(A_ACTOR)).set(VALUE.set(A_VALUE))),
    ];
    plans.extend(crate::person::functions());
    plans
}

#[cfg(test)]
mod tests {
    #[test]
    fn plans_fit_the_database_contract() {
        v2_db_use::Schema::new("flags", &super::tables(), &super::functions()).expect("flag plans");
    }
}
