//! What the module `userdata` asks: the runs of one user and what they used in a
//! day. Without a database both live in the memory of one worker and go by
//! themselves, so there is nothing to give.

use v2_db_use::{Arg, Col, Fun, Function, Store, page, remove};
use v2_userdata_contract::{Shown, Source, person_services, same};

use crate::book::tables::{
    AGENT, BODY, CALLS, DAY, ID, MADE, RUNS, SPEND, STATE, TENANT, TOKENS, USER, WHO,
};
use crate::core::{Books, Core};
use crate::memory::tables::{EXPIRES, NOTES, TEXT, VECTOR_MODEL};

const RUNS_OF: Fun = Fun("runs_of_person");
const SPEND_OF: Fun = Fun("spend_of_person");
const DROP_RUNS: Fun = Fun("drop_runs_of_person");
const DROP_SPEND: Fun = Fun("drop_spend_of_person");
const NOTES_OF: Fun = Fun("notes_of_person");
const DROP_NOTES: Fun = Fun("drop_notes_of_person");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_WHO: Arg = Arg::of("who", WHO);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_IDS: Arg = Arg::of("ids", ID).list();
const PART: i64 = 200;

/// The spend rows name a user as `u:ID`; `t` is the tenant.
fn spender(user: &str) -> String {
    format!("u:{user}")
}

const SOURCES: &[Source] = &[
    Source {
        table: "agent runs",
        kept: "",
        page: RUNS_OF,
        drop: Some(DROP_RUNS),
        other: None,
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[Shown::Text(AGENT), Shown::Text(STATE), Shown::Text(BODY), Shown::Time(MADE)],
    },
    Source {
        table: "agent spend",
        kept: "",
        page: SPEND_OF,
        drop: Some(DROP_SPEND),
        other: None,
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: WHO,
        named: spender,
        shown: &[Shown::Int(DAY), Shown::Int(TOKENS), Shown::Int(CALLS)],
    },
    Source {
        table: "agent notes",
        kept: "",
        page: NOTES_OF,
        drop: Some(DROP_NOTES),
        other: None,
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        // The vector is made from the text and goes with the row; its model is shown.
        shown: &[Shown::Text(TEXT), Shown::Time(MADE), Shown::Time(EXPIRES), Shown::Maybe(VECTOR_MODEL)],
    },
];

pub(crate) fn functions() -> [Function; 6] {
    let runs: &[Col] = &[ID, TENANT, USER, AGENT, STATE, BODY, MADE];
    let spend: &[Col] = &[ID, TENANT, WHO, DAY, TOKENS, CALLS];
    let drop = |fun, table| {
        Function::new(fun, &[A_IDS]).then(remove(table).when(ID.among(A_IDS))).gives_count()
    };
    [
        Function::new(RUNS_OF, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(RUNS, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).by(ID.asc()))
            .gives(runs),
        Function::new(SPEND_OF, &[A_TENANT, A_WHO, A_CURSOR])
            .then(page(SPEND, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(WHO.eq(A_WHO)).by(ID.asc()))
            .gives(spend),
        Function::new(NOTES_OF, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(NOTES, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).by(ID.asc()))
            .gives(&[ID, TENANT, USER, TEXT, MADE, EXPIRES, VECTOR_MODEL]),
        drop(DROP_NOTES, NOTES),
        drop(DROP_RUNS, RUNS),
        drop(DROP_SPEND, SPEND),
    ]
}

fn store(core: &Core) -> Option<&Store> {
    match &core.books {
        Books::Db(book) => Some(&book.store),
        Books::Mem(_) => None,
    }
}

person_services!(std::sync::Arc<Core>, store, SOURCES);
