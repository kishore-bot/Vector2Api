//! The tables of the module and their columns.

use v2_db_use::{Col, Table, Tenant};

pub(crate) const JOBS: &str = "v2_jobs";
pub(crate) const SLOTS: &str = "v2_job_slots";
pub(crate) const SCHEDULES: &str = "v2_job_schedules";

pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const NAME: Col = Col::text("name");
/// "" for a job without a tenant. A worker reads the jobs of all tenants, so
/// this is a normal column.
pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const USER: Col = Col::text("user_id");
/// The permissions at the time of asking, separated by spaces.
pub(crate) const PERMS: Col = Col::text("permissions");
/// Asked for with a limited credential, such as an API key: the run is limited too.
pub(crate) const LIMITED: Col = Col::bool("limited");
pub(crate) const INPUT: Col = Col::text("input");
/// The input is base64 of bytes that are no text.
pub(crate) const BINARY: Col = Col::bool("is_binary");
pub(crate) const STATE: Col = Col::int("state");
/// Minus the priority, so that every index is read upwards.
pub(crate) const RANK: Col = Col::int("rank_order");
/// The place in the fair order of the tenants (see `add.rs`).
pub(crate) const TURN: Col = Col::int("turn");
pub(crate) const RUN_AT: Col = Col::time("run_at");
pub(crate) const MADE: Col = Col::time("made");
pub(crate) const ATTEMPT: Col = Col::int("attempt");
/// Tries that the job has in all, for a retry by hand.
pub(crate) const TRIES: Col = Col::int("tries");
/// Tries that may still start.
pub(crate) const LEFT: Col = Col::int("tries_left");
/// The key against double jobs while the job waits; else the id of the job.
pub(crate) const DEDUPE: Col = Col::text("dedupe");
/// Counts the asks that met a waiting job, which locks its row until they commit.
pub(crate) const ASKED: Col = Col::int("asked");
pub(crate) const TOKEN: Col = Col::text("token").nullable();
pub(crate) const LEASE: Col = Col::time("lease_until").nullable();
pub(crate) const FINISHED: Col = Col::time("finished").nullable();
pub(crate) const ERROR: Col = Col::text("error_class").nullable();
pub(crate) const MESSAGE: Col = Col::text("error_text").nullable();
/// Made by a schedule.
pub(crate) const SCHEDULED: Col = Col::bool("scheduled");
pub(crate) const SLOT_NAME: Col = Col::text("name");
pub(crate) const NUMBER: Col = Col::int("number");
pub(crate) const HOLDER: Col = Col::text("token").nullable();
pub(crate) const HELD_UNTIL: Col = Col::time("held_until").nullable();

pub(crate) const SCHEDULE: Col = Col::text("name");
pub(crate) const SPEC: Col = Col::text("spec");
pub(crate) const NEXT_AT: Col = Col::time("next_at");
/// The clock of the database when the row was last looked at.
pub(crate) const SEEN: Col = Col::time("seen").nullable();

pub(crate) fn tables() -> [Table; 3] {
    let jobs = Table::new(JOBS, Tenant::NoTenant)
        .key(ID)
        .column(NAME)
        .column(TENANT)
        .column(USER)
        .column(PERMS)
        .column(LIMITED)
        .column(INPUT)
        .column(BINARY)
        .column(STATE)
        .column(RANK)
        .column(TURN)
        .column(RUN_AT)
        .made_now(MADE)
        .column(ATTEMPT)
        .column(TRIES)
        .column(LEFT)
        .column(DEDUPE)
        .column_or(ASKED, 0_i64)
        .column(TOKEN)
        .column(LEASE)
        .column(FINISHED)
        .column(ERROR)
        .column(MESSAGE)
        .column(SCHEDULED)
        .unique(&[DEDUPE])
        // The peek of the runner, and the head of the fair order.
        .index(&[STATE, RANK, TURN])
        // The last turn of a tenant, and how many of its jobs wait.
        .index(&[STATE, TENANT, RANK, TURN])
        // Delayed jobs that are due, leases that ended, finished rows to remove.
        .index(&[STATE, RUN_AT])
        .index(&[STATE, LEASE])
        .index(&[STATE, FINISHED])
        .index(&[STATE, NAME]);
    let slots = Table::new(SLOTS, Tenant::NoTenant)
        .key(ID)
        .column(SLOT_NAME)
        .column(NUMBER)
        .column(HOLDER)
        .column(HELD_UNTIL)
        .unique(&[SLOT_NAME, NUMBER])
        .index(&[HOLDER]);
    let schedules = Table::new(SCHEDULES, Tenant::NoTenant)
        .key(SCHEDULE)
        .column(SPEC)
        .column(NEXT_AT)
        .column(SEEN)
        .index(&[NEXT_AT]);
    [jobs, slots, schedules]
}
