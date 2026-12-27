//! What the module `userdata` asks. A payment names who paid. It is a record of
//! charges, so it is shown and kept.

use v2_db_use::{Arg, Fun, Function, Store, page};
use v2_userdata_contract::{Shown, Source, person_services, same};

use crate::core::Core;
use crate::store::{AMOUNT, ASSET, ID, MADE, NETWORK, OPERATION, PAYER, PAYMENTS, PERSON, STATE, TENANT};

const PAID_BY: Fun = Fun("paid_by_person");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_PERSON: Arg = Arg::of("person", PERSON);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const PART: i64 = 200;

const SOURCES: &[Source] = &[Source {
    table: "payments",
    kept: "a record of charges: it must show what was paid, and by whom",
    page: PAID_BY,
    drop: None,
    other: None,
    scoped: false,
    key: ID,
    tenant: Some(TENANT),
    user: PERSON,
    named: same,
    shown: &[
        Shown::Text(OPERATION),
        Shown::Text(PAYER),
        Shown::Text(AMOUNT),
        Shown::Text(NETWORK),
        Shown::Text(ASSET),
        Shown::Text(STATE),
        Shown::Time(MADE),
    ],
}];

pub(crate) fn functions() -> [Function; 1] {
    [Function::new(PAID_BY, &[A_TENANT, A_PERSON, A_CURSOR])
        .then(page(PAYMENTS, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(PERSON.eq(A_PERSON)).by(ID.asc()))
        .gives(&[ID, TENANT, PERSON, OPERATION, PAYER, AMOUNT, NETWORK, ASSET, STATE, MADE])]
}

/// Off without settings: the app has no table of payments then.
fn store(core: &Core) -> Option<&Store> {
    core.settings.on().then_some(&core.store)
}

person_services!(std::sync::Arc<Core>, store, SOURCES);
