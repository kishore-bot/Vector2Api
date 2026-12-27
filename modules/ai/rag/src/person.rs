//! What the module `userdata` asks. Only a queued document names a user: who
//! queued it. The document is the tenant's, so an erase keeps it and forgets
//! the name. Stored documents and their chunks name no user.

use v2_db_use::{Arg, Fun, Function, Store, change, page};
use v2_userdata_contract::{Shown, Source, person_services, same};

use crate::core::Core;
use crate::store::tables::{BODY, DOCUMENT, ID, PENDING, SOURCE, TENANT, USER};

const QUEUED_OF: Fun = Fun("queued_of_person");
const FORGET_QUEUED: Fun = Fun("forget_in_queued");

const A_USER: Arg = Arg::of("user", USER);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_IDS: Arg = Arg::of("ids", ID).list();
const PART: i64 = 100;

const SOURCES: &[Source] = &[Source {
    table: "rag queued documents",
    kept: "",
    page: QUEUED_OF,
    drop: Some(FORGET_QUEUED),
    other: None,
    scoped: true,
    key: ID,
    tenant: Some(TENANT),
    user: USER,
    named: same,
    shown: &[Shown::Text(DOCUMENT), Shown::Text(SOURCE), Shown::Text(BODY)],
}];

pub(crate) fn functions() -> [Function; 2] {
    [
        Function::new(QUEUED_OF, &[A_USER, A_CURSOR])
            .then(page(PENDING, PART, A_CURSOR).when(USER.eq(A_USER)).by(ID.asc()))
            .gives(&[ID, USER, DOCUMENT, SOURCE, BODY]),
        Function::new(FORGET_QUEUED, &[A_IDS])
            .then(change(PENDING).when(ID.among(A_IDS)).set(USER.set("")))
            .gives_count(),
    ]
}

fn store(core: &Core) -> Option<&Store> {
    Some(&core.store)
}

person_services!(std::sync::Arc<Core>, store, SOURCES);
