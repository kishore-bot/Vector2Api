//! What the module `userdata` asks: the rows of one user, to show or remove.
//! Both tables hold a person.

use v2_db_use::{Arg, Fun, Function, Store, page, remove};
use v2_userdata_contract::{Shown, Source, person_services, same};

use crate::core::{Core, Shared};
use crate::store::{
    BODY, DELIVERIES, ID, KEY, KIND, MADE, NOTICE, NOTICES, PREFS, REASON, RECEIVER, SEEN, SHOWN, STATE, TENANT,
    TITLE, USER, WAY, WAYS,
};

const PREFS_OF: Fun = Fun("prefs_of");
const NOTICES_OF: Fun = Fun("notices_of");
const DROP_PREFS: Fun = Fun("drop_prefs");
const DROP_NOTICES: Fun = Fun("drop_notices");
const SENT_OF: Fun = Fun("sent_of");
const DROP_SENT: Fun = Fun("drop_sent");

const A_USER: Arg = Arg::of("user", USER);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_IDS: Arg = Arg::of("ids", ID).list();
const PART: i64 = 200;

const SOURCES: &[Source] = &[
    Source {
        table: "notify preferences",
        kept: "",
        page: PREFS_OF,
        drop: Some(DROP_PREFS),
        other: None,
        scoped: true,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[Shown::Text(KIND), Shown::Text(WAYS)],
    },
    Source {
        table: "notify notices",
        kept: "",
        page: NOTICES_OF,
        drop: Some(DROP_NOTICES),
        other: None,
        scoped: true,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[
            Shown::Text(KIND),
            Shown::Text(KEY),
            Shown::Text(TITLE),
            Shown::Text(BODY),
            Shown::Bool(SHOWN),
            Shown::Bool(SEEN),
            Shown::Time(MADE),
        ],
    },
    Source {
        table: "notify mail, text and push messages",
        kept: "",
        page: SENT_OF,
        drop: Some(DROP_SENT),
        other: None,
        scoped: true,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[
            Shown::Text(WAY),
            Shown::Text(RECEIVER),
            Shown::Text(TITLE),
            Shown::Text(BODY),
            Shown::Text(STATE),
            Shown::Text(REASON),
            Shown::Time(MADE),
        ],
    },
];

pub(crate) fn functions() -> [Function; 6] {
    let of = |fun, table, columns: &[v2_db_use::Col]| {
        Function::new(fun, &[A_USER, A_CURSOR])
            .then(page(table, PART, A_CURSOR).when(USER.eq(A_USER)).by(ID.asc()))
            .gives(columns)
    };
    let drop = |fun, table| {
        Function::new(fun, &[A_IDS]).then(remove(table).when(ID.among(A_IDS))).gives_count()
    };
    [
        of(PREFS_OF, PREFS, &[ID, USER, KIND, WAYS]),
        of(NOTICES_OF, NOTICES, &[ID, USER, KIND, KEY, TITLE, BODY, SHOWN, SEEN, MADE]),
        drop(DROP_PREFS, PREFS),
        drop(DROP_NOTICES, NOTICES),
        of(SENT_OF, DELIVERIES, &[ID, USER, NOTICE, WAY, RECEIVER, TITLE, BODY, STATE, REASON, MADE]),
        drop(DROP_SENT, DELIVERIES),
    ]
}

fn store(core: &Core) -> Option<&Store> {
    Some(&core.store)
}

person_services!(Shared, store, SOURCES);
