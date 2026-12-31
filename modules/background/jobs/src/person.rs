//! What the module `userdata` asks: the rows of one user. Jobs, batches and sagas
//! hold the user who asked for them. A job that runs is not removed under its
//! worker; a job of another module stays and only forgets the user. A saga that
//! has not ended stays: a stopped undo runs again first, and while it cannot end
//! the erase is not done.

use std::sync::Arc;

use v2_db_use::{Arg, Col, Fun, Function, Row, Store, change, find, page, remove};
use v2_sdk::{Call, Error, Work};
use v2_userdata_contract::{Other, Shown, Source, person_services, same};

use crate::core::Core;
use crate::state::{ENDED, MEMBER_OPEN, READY, RUNNING, SAGA_RUNNING, SAGA_STUCK, SAGA_UNDOING, WAITING};
use crate::store::batches::{BATCH, BATCHES, MEMBERS};
use crate::store::sagas::{ANSWERS, JOB, SAGAS, WAS};
use crate::store::tables::{ID, INPUT, JOBS, MADE, NAME, PERMS, STATE, TENANT, USER};

const JOBS_OF: Fun = Fun("jobs_of");
const DROP_JOBS: Fun = Fun("drop_jobs_of");
const FORGET_IN_JOBS: Fun = Fun("forget_in_jobs");
const NEEDED_BY_BATCHES: Fun = Fun("jobs_needed_by_batches");
const NEEDED_BY_SAGAS: Fun = Fun("jobs_needed_by_sagas");
const NEEDED_BY_UNDOING: Fun = Fun("jobs_needed_by_undoing");
const BATCHES_OF: Fun = Fun("batches_of");
const DROP_BATCHES: Fun = Fun("drop_batches_of");
const SAGAS_OF: Fun = Fun("sagas_of");
const UNDO_STOPPED: Fun = Fun("sagas_undo_stopped_of");
const DROP_SAGAS: Fun = Fun("drop_sagas_of");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_IDS: Arg = Arg::of("ids", ID).list();
const PART: i64 = 200;

/// A job of another module, such as `rag/put`: its work goes on without the user.
fn of_a_module(row: &Row) -> Result<bool, Error> {
    // A finished one is removed like any job: its input can name the person.
    let open = [WAITING, READY, RUNNING].map(i64::from).contains(&row.get::<i64>(STATE)?);
    Ok(open && row.get::<String>(NAME)?.contains('/'))
}

/// A saga that has not ended keeps its row, or it loses its undo steps.
fn saga_open(row: &Row) -> Result<bool, Error> {
    Ok([SAGA_RUNNING, SAGA_UNDOING, SAGA_STUCK].map(i64::from).contains(&row.get::<i64>(STATE)?))
}

/// A batch that runs still counts its members.
fn batch_runs(row: &Row) -> Result<bool, Error> {
    Ok(row.get::<i64>(STATE)? != i64::from(ENDED))
}

const SOURCES: &[Source] = &[
    // Sagas and batches first, so that the jobs of those that ended go in one run.
    Source {
        table: "job sagas",
        kept: "",
        page: SAGAS_OF,
        drop: Some(DROP_SAGAS),
        other: Some(Other { goes: saga_open, instead: None, needed: &[] }),
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[Shown::Text(NAME), Shown::Text(INPUT), Shown::Text(ANSWERS), Shown::Int(STATE)],
    },
    Source {
        table: "job batches",
        kept: "",
        page: BATCHES_OF,
        drop: Some(DROP_BATCHES),
        other: Some(Other { goes: batch_runs, instead: None, needed: &[] }),
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[Shown::Text(NAME), Shown::Int(STATE)],
    },
    Source {
        table: "jobs",
        kept: "",
        page: JOBS_OF,
        drop: Some(DROP_JOBS),
        // A saga or batch that runs waits for its jobs: without them it would never end.
        other: Some(Other {
            goes: of_a_module,
            instead: Some(FORGET_IN_JOBS),
            needed: &[(NEEDED_BY_BATCHES, ID), (NEEDED_BY_SAGAS, JOB), (NEEDED_BY_UNDOING, JOB)],
        }),
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[Shown::Text(NAME), Shown::Text(INPUT), Shown::Int(STATE), Shown::Time(MADE)],
    },
];

/// The jobs that sagas in this state wait for.
fn saga_jobs(fun: Fun, state: i32) -> Function {
    Function::new(fun, &[A_IDS])
        .then(find(SAGAS).when(JOB.among(A_IDS)).when(STATE.eq(i64::from(state))).limit(PART))
        .gives(&[JOB])
}

pub(crate) fn functions() -> [Function; 11] {
    let of = |fun, table, columns: &[Col]| {
        Function::new(fun, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(table, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).by(ID.asc()))
            .gives(columns)
    };
    [
        of(JOBS_OF, JOBS, &[ID, TENANT, USER, NAME, INPUT, STATE, MADE]),
        of(BATCHES_OF, BATCHES, &[ID, TENANT, USER, NAME, STATE]),
        of(SAGAS_OF, SAGAS, &[ID, TENANT, USER, NAME, INPUT, ANSWERS, STATE]),
        Function::new(UNDO_STOPPED, &[A_TENANT, A_USER])
            .then(
                find(SAGAS)
                    .when(TENANT.eq(A_TENANT))
                    .when(USER.eq(A_USER))
                    .when(STATE.eq(i64::from(SAGA_STUCK)))
                    .when(WAS.eq(i64::from(SAGA_UNDOING)))
                    .limit(PART),
            )
            .gives(&[ID]),
        Function::new(NEEDED_BY_BATCHES, &[A_IDS])
            .then(find(MEMBERS).when(ID.among(A_IDS)).when(STATE.eq(i64::from(MEMBER_OPEN))).limit(PART))
            .gives(&[ID]),
        saga_jobs(NEEDED_BY_SAGAS, SAGA_RUNNING),
        saga_jobs(NEEDED_BY_UNDOING, SAGA_UNDOING),
        Function::new(DROP_JOBS, &[A_IDS])
            .then(remove(JOBS).when(ID.among(A_IDS)).when(STATE.ne(i64::from(RUNNING))))
            .gives_count(),
        Function::new(FORGET_IN_JOBS, &[A_IDS])
            .then(change(JOBS).when(ID.among(A_IDS)).set(USER.set("")).set(PERMS.set("")))
            .gives_count(),
        Function::new(DROP_BATCHES, &[A_IDS])
            .then(remove(MEMBERS).when(BATCH.among(A_IDS)))
            .then(remove(BATCHES).when(ID.among(A_IDS)))
            .gives_count(),
        Function::new(DROP_SAGAS, &[A_IDS]).then(remove(SAGAS).when(ID.among(A_IDS))).gives_count(),
    ]
}

fn store(core: &Core) -> Option<&Store> {
    Some(&core.store)
}

person_services!(Arc<Core>, store, SOURCES);

/// Runs the stopped undos of the person again. One that stops once more keeps its
/// saga, and the next walk of the erase tries it again.
async fn undo_stopped(core: &Core, tenant: &str, user: &str) -> Result<(), Error> {
    for row in core.run(UNDO_STOPPED, &[tenant.into(), user.into()]).await?.rows()? {
        let id: String = row.get(ID)?;
        core.warn(&format!("jobs: an erase waits for the undo of the saga {id}. See `vector2 jobs sagas`"));
        crate::saga::command::retry(core, &id).await?;
    }
    Ok(())
}

/// `jobs.person_erase/1`: as `erase`, and at the first block of a walk the stopped
/// undos of the person run again.
pub(crate) fn erase_after_undos(call: Call<Arc<Core>>) -> Work {
    let core = Arc::clone(call.instance());
    let asked = call.args().and_then(|args| v2_userdata_contract::read_args(&args));
    let erasing = erase(call);
    Box::pin(async move {
        let ask = asked?;
        if ask.after.is_none() {
            undo_stopped(&core, &ask.tenant, &ask.user).await?;
        }
        erasing.await
    })
}
