//! The two tables and their functions (`v2-db-use`). The clean-up works for all
//! tenants, so the tenant is a normal column: every other function takes it as its
//! first argument and puts it into its condition or its new row.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, add, any, change, clock, clock_plus, find, put, remove};

pub(crate) const RUNS: &str = "v2_agent_runs";
pub(crate) const SPEND: &str = "v2_agent_spend";

pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const USER: Col = Col::text("user_id");
pub(crate) const AGENT: Col = Col::text("agent");
pub(crate) const STATE: Col = Col::text("state");
pub(crate) const TOKEN: Col = Col::text("token");
pub(crate) const LEASE: Col = Col::time("lease");
pub(crate) const UNTIL: Col = Col::time("until_time");
pub(crate) const DIGEST: Col = Col::text("digest");
pub(crate) const BODY: Col = Col::text("body");
pub(crate) const MADE: Col = Col::time("made");
/// The last change of a run: what its age is counted from.
pub(crate) const CHANGED: Col = Col::time("changed");
pub(crate) const WHO: Col = Col::text("who");
pub(crate) const DAY: Col = Col::int("day");
pub(crate) const TOKENS: Col = Col::int("tokens");
pub(crate) const CALLS: Col = Col::int("calls");

pub(crate) const CREATE: Fun = Fun("create");
pub(crate) const GET: Fun = Fun("get");
pub(crate) const SAVE: Fun = Fun("save");
pub(crate) const CLAIM_YES: Fun = Fun("claim_yes");
pub(crate) const CLAIM_NO: Fun = Fun("claim_no");
pub(crate) const CLAIM_LATE: Fun = Fun("claim_late");
pub(crate) const CLAIM_DEAD: Fun = Fun("claim_dead");
pub(crate) const DECIDE: Fun = Fun("decide");
pub(crate) const STOP: Fun = Fun("stop");
pub(crate) const WAITING: Fun = Fun("waiting");
pub(crate) const WAITING_OF: Fun = Fun("waiting_of");
pub(crate) const UNFINISHED: Fun = Fun("unfinished");
pub(crate) const FORGET: Fun = Fun("forget");
// The only functions without a tenant. They give ids of old rows and remove old rows.
pub(crate) const OLD_RUNS: Fun = Fun("old_runs");
pub(crate) const DROP_OLD_RUNS: Fun = Fun("drop_old_runs");
pub(crate) const OLD_SPEND: Fun = Fun("old_spend");
pub(crate) const DROP_OLD_SPEND: Fun = Fun("drop_old_spend");
pub(crate) const DAY_ROW: Fun = Fun("day_row");
pub(crate) const RESERVE: Fun = Fun("reserve");
pub(crate) const SETTLE: Fun = Fun("settle");
pub(crate) const RELEASE: Fun = Fun("release");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const BEFORE_DAY: Arg = Arg::int("before");
const BACK: Arg = Arg::int("back");
const IDS: Arg = Arg::of("ids", ID).list();
const A_ID: Arg = Arg::of("id", ID);
const A_USER: Arg = Arg::of("user", USER);
const A_AGENT: Arg = Arg::of("agent", AGENT);
const A_STATE: Arg = Arg::of("state", STATE);
const A_TOKEN: Arg = Arg::of("token", TOKEN);
const A_DIGEST: Arg = Arg::of("digest", DIGEST);
const A_BODY: Arg = Arg::of("body", BODY);
const SECONDS: Arg = Arg::int("seconds");
const A_WHO: Arg = Arg::of("who", WHO);
const A_DAY: Arg = Arg::of("day", DAY);
const AMOUNT: Arg = Arg::int("amount");
const ROOM: Arg = Arg::int("room");
const MOST: Arg = Arg::int("most");

/// What a read of a run gives.
pub(crate) const COLUMNS: [Col; 6] = [ID, USER, AGENT, STATE, DIGEST, BODY];

pub(crate) fn tables() -> [Table; 3] {
    let runs = Table::new(RUNS, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(USER)
        .column(AGENT)
        .column(STATE)
        .column(TOKEN)
        .column(LEASE)
        .column(UNTIL)
        .column(DIGEST)
        .column(BODY)
        .made_now(MADE)
        .column(CHANGED)
        .index(&[TENANT, STATE, MADE])
        .index(&[TENANT, USER, STATE])
        .index(&[CHANGED]);
    let spend = Table::new(SPEND, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(WHO)
        .column(DAY)
        .column(TOKENS)
        .column(CALLS)
        .unique(&[TENANT, WHO, DAY])
        .index(&[DAY]);
    [runs, spend, crate::memory::tables::table()]
}

pub(crate) fn functions() -> Vec<Function> {
    // A claim takes the run, uses up the digest and starts a new lease.
    let claim = |step: v2_db_use::Step| {
        step.when(TENANT.eq(A_TENANT))
            .when(ID.eq(A_ID))
            .set(CHANGED.set(clock()))
            .set(STATE.set("running"))
            .set(DIGEST.set(""))
            .set(TOKEN.set(A_TOKEN))
            .set(LEASE.set(clock_plus(SECONDS)))
    };
    let mut all = vec![
        Function::new(CREATE, &[A_TENANT, A_USER, A_AGENT, A_TOKEN, SECONDS, A_BODY])
            .then(
                add(RUNS)
                    .set(TENANT.set(A_TENANT))
                    .set(CHANGED.set(clock()))
                    .set(USER.set(A_USER))
                    .set(AGENT.set(A_AGENT))
                    .set(STATE.set("running"))
                    .set(TOKEN.set(A_TOKEN))
                    .set(LEASE.set(clock_plus(SECONDS)))
                    .set(UNTIL.set(clock()))
                    .set(DIGEST.set(""))
                    .set(BODY.set(A_BODY)),
            )
            .gives(&[ID]),
        Function::new(GET, &[A_TENANT, A_ID]).then(find(RUNS).when(TENANT.eq(A_TENANT)).when(ID.eq(A_ID)).limit(1))
            .gives(&COLUMNS),
        Function::new(SAVE, &[A_TENANT, A_ID, A_TOKEN, A_STATE, A_DIGEST, SECONDS, A_BODY])
            .then(
                change(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .set(CHANGED.set(clock()))
                    .when(TOKEN.eq(A_TOKEN))
                    .when(STATE.eq("running"))
                    .set(STATE.set(A_STATE))
                    .set(DIGEST.set(A_DIGEST))
                    .set(LEASE.set(clock_plus(SECONDS)))
                    .set(UNTIL.set(clock_plus(SECONDS)))
                    .set(BODY.set(A_BODY)),
            )
            .gives_count(),
        Function::new(CLAIM_YES, &[A_TENANT, A_ID, A_DIGEST, A_TOKEN, SECONDS])
            .then(claim(change(RUNS).when(STATE.eq("approved")).when(DIGEST.eq(A_DIGEST)).when(UNTIL.gt(clock()))))
            .gives_count(),
        Function::new(CLAIM_NO, &[A_TENANT, A_ID, A_TOKEN, SECONDS])
            .then(claim(change(RUNS).when(STATE.eq("declined"))))
            .gives_count(),
        Function::new(CLAIM_LATE, &[A_TENANT, A_ID, A_TOKEN, SECONDS])
            .then(claim(
                change(RUNS)
                    .when(any([STATE.eq("approved"), STATE.eq("waiting")]))
                    .when(UNTIL.le(clock())),
            ))
            .gives_count(),
        Function::new(CLAIM_DEAD, &[A_TENANT, A_ID, A_TOKEN, SECONDS])
            .then(claim(change(RUNS).when(STATE.eq("running")).when(LEASE.le(clock()))))
            .gives_count(),
        Function::new(DECIDE, &[A_TENANT, A_ID, A_DIGEST, A_STATE, SECONDS])
            .then(
                change(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .set(CHANGED.set(clock()))
                    .when(STATE.eq("waiting"))
                    .when(DIGEST.eq(A_DIGEST))
                    .when(UNTIL.gt(clock()))
                    .set(STATE.set(A_STATE))
                    .set(UNTIL.set(clock_plus(SECONDS))),
            )
            .gives_count(),
        Function::new(STOP, &[A_TENANT, A_ID, A_USER])
            .then(
                change(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .set(CHANGED.set(clock()))
                    .when(USER.eq(A_USER))
                    .when(any([
                        STATE.eq("running"),
                        STATE.eq("waiting"),
                        STATE.eq("approved"),
                        STATE.eq("declined"),
                    ]))
                    .set(STATE.set("stopped"))
                    .set(DIGEST.set("")),
            )
            .gives_count(),
        Function::new(WAITING, &[A_TENANT])
            .then(
                find(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(STATE.eq("waiting"))
                    .when(UNTIL.gt(clock()))
                    .by(MADE.asc())
                    .limit(50),
            )
            .gives(&COLUMNS),
        Function::new(WAITING_OF, &[A_TENANT, A_USER])
            .then(
                find(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(USER.eq(A_USER))
                    .when(STATE.eq("waiting"))
                    .when(UNTIL.gt(clock()))
                    .by(MADE.asc())
                    .limit(50),
            )
            .gives(&COLUMNS),
        Function::new(UNFINISHED, &[A_TENANT, A_USER])
            .then(
                find(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(USER.eq(A_USER))
                    .when(any([
                        STATE.eq("running"),
                        STATE.eq("waiting"),
                        STATE.eq("approved"),
                        STATE.eq("declined"),
                    ]))
                    .by(MADE.desc())
                    .limit(50),
            )
            .gives(&COLUMNS),
        Function::new(FORGET, &[A_TENANT, A_ID, A_USER])
            .then(
                remove(RUNS)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .when(USER.eq(A_USER))
                    .when(any([STATE.eq("done"), STATE.eq("stopped"), STATE.eq("failed")])),
            )
            .gives_count(),
    ];
    all.extend(spend_functions());
    all.extend(clean_functions());
    all.extend(crate::person::functions());
    all.extend(crate::memory::tables::functions());
    all
}

/// The spend of each day: of a user and of a tenant.
fn spend_functions() -> [Function; 4] {
    [
        Function::new(DAY_ROW, &[A_TENANT, A_WHO, A_DAY])
            .then(
                put(SPEND, &[TENANT, WHO, DAY])
                    .set(TENANT.set(A_TENANT))
                    .set(WHO.set(A_WHO))
                    .set(DAY.set(A_DAY))
                    .set(TOKENS.set(0_i64))
                    .set(CALLS.set(0_i64))
                    .update(CALLS.set(CALLS.plus(0_i64))),
            )
            .gives(&[ID]),
        // The check and the sum are one step, so two calls never pass together.
        Function::new(RESERVE, &[A_TENANT, A_WHO, A_DAY, AMOUNT, ROOM, MOST])
            .then(
                change(SPEND)
                    .when(TENANT.eq(A_TENANT))
                    .when(WHO.eq(A_WHO))
                    .when(DAY.eq(A_DAY))
                    .when(TOKENS.le(ROOM))
                    .when(CALLS.lt(MOST))
                    .set(TOKENS.set(TOKENS.plus(AMOUNT)))
                    .set(CALLS.set(CALLS.plus(1_i64))),
            )
            .gives_count(),
        Function::new(SETTLE, &[A_TENANT, A_WHO, A_DAY, AMOUNT])
            .then(
                change(SPEND)
                    .when(TENANT.eq(A_TENANT))
                    .when(WHO.eq(A_WHO))
                    .when(DAY.eq(A_DAY))
                    .set(TOKENS.set(TOKENS.plus(AMOUNT))),
            )
            .gives_count(),
        Function::new(RELEASE, &[A_TENANT, A_WHO, A_DAY, AMOUNT])
            .then(
                change(SPEND)
                    .when(TENANT.eq(A_TENANT))
                    .when(WHO.eq(A_WHO))
                    .when(DAY.eq(A_DAY))
                    .set(TOKENS.set(TOKENS.plus(AMOUNT)))
                    .set(CALLS.set(CALLS.plus(-1_i64))),
            )
            .gives_count(),
    ]
}

/// What finds and removes old rows.
fn clean_functions() -> [Function; 4] {
    [
        // Old: not changed for `keep`, and no lease lives. A block is found, then
        // removed with the condition asked again. No `take`: Neo4j has none.
        Function::new(OLD_RUNS, &[BACK, MOST])
            .then(
                find(RUNS)
                    .when(CHANGED.le(clock_plus(BACK)))
                    .when(LEASE.le(clock()))
                    .by(CHANGED.asc())
                    .limit(MOST),
            )
            .gives(&[ID]),
        Function::new(DROP_OLD_RUNS, &[IDS, BACK])
            .then(remove(RUNS).when(ID.among(IDS)).when(CHANGED.le(clock_plus(BACK))).when(LEASE.le(clock())))
            .gives_count(),
        Function::new(OLD_SPEND, &[BEFORE_DAY, MOST])
            .then(find(SPEND).when(DAY.lt(BEFORE_DAY)).by(DAY.asc()).limit(MOST))
            .gives(&[ID]),
        Function::new(DROP_OLD_SPEND, &[IDS, BEFORE_DAY])
            .then(remove(SPEND).when(ID.among(IDS)).when(DAY.lt(BEFORE_DAY)))
            .gives_count(),
    ]
}
