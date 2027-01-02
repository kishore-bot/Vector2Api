//! What the module `userdata` asks: the stored events that tell about one user, such
//! as the notices of `notify`, to show or remove. A delivery that still waits ends
//! without a try when its event is gone.

use v2_db_use::{Arg, Fun, Function, Store, page, remove};
use v2_userdata_contract::{Shown, Source, person_services, same};

use crate::core::{Core, Shared};
use crate::store::tables::{BODY, EVENTS, ID, KIND, MADE, PERSON, TENANT};

const EVENTS_OF: Fun = Fun("events_of");
const DROP_EVENTS: Fun = Fun("drop_events");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::text("user");
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_IDS: Arg = Arg::of("ids", ID).list();
const PART: i64 = 200;

const SOURCES: &[Source] = &[Source {
    table: "webhook events",
    kept: "",
    page: EVENTS_OF,
    drop: Some(DROP_EVENTS),
    other: None,
    scoped: false,
    key: ID,
    tenant: Some(TENANT),
    user: PERSON,
    named: same,
    shown: &[Shown::Text(KIND), Shown::Text(BODY), Shown::Time(MADE)],
}];

pub(crate) fn functions() -> [Function; 2] {
    [
        Function::new(EVENTS_OF, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(EVENTS, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(PERSON.eq(A_USER)).by(ID.asc()))
            .gives(&[ID, TENANT, PERSON, KIND, BODY, MADE]),
        Function::new(DROP_EVENTS, &[A_IDS]).then(remove(EVENTS).when(ID.among(A_IDS))).gives_count(),
    ]
}

fn store(core: &Core) -> Option<&Store> {
    Some(&core.store)
}

person_services!(Shared, store, SOURCES);
