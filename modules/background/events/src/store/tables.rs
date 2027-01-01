//! The tables of the module and their columns.

use v2_db_use::{Col, Table, Tenant};

pub(crate) const EVENTS: &str = "v2_events";
pub(crate) const DELIVERIES: &str = "v2_event_deliveries";
pub(crate) const COUNTER: &str = "v2_event_counter";

pub(crate) const ID: Col = Col::uuid("id");
/// The name of the event type.
pub(crate) const NAME: Col = Col::text("name");
/// "" for an event of no tenant. The module reads all tenants, so this is a
/// normal column.
pub(crate) const TENANT: Col = Col::text("tenant");
/// "" for none.
pub(crate) const KEY: Col = Col::text("event_key");
pub(crate) const DATA: Col = Col::text("data");
/// How many listeners led to this event.
pub(crate) const DEPTH: Col = Col::int("depth");
pub(crate) const MADE: Col = Col::time("made");
/// The order in which events became visible; 0 until the commit was seen.
pub(crate) const PLACE: Col = Col::int("place");
/// The service of a split app that the event belongs to: services may share one
/// database, and each one places and reads its own. Empty in an app that is not split.
pub(crate) const SERVICE: Col = Col::text("service").nullable();

pub(crate) const EVENT: Col = Col::uuid("event_id");
pub(crate) const LISTENER: Col = Col::text("listener");
pub(crate) const STATE: Col = Col::int("state");
/// The place in the fair order of the tenants.
pub(crate) const TURN: Col = Col::int("turn");
pub(crate) const RUN_AT: Col = Col::time("run_at");
pub(crate) const ATTEMPT: Col = Col::int("attempt");
/// Tries in all, for a retry by hand.
pub(crate) const TRIES: Col = Col::int("tries");
/// Tries that may still start.
pub(crate) const LEFT: Col = Col::int("tries_left");
pub(crate) const TOKEN: Col = Col::text("token").nullable();
pub(crate) const LEASE: Col = Col::time("lease_until").nullable();
pub(crate) const FINISHED: Col = Col::time("finished").nullable();
pub(crate) const ERROR: Col = Col::text("error_class").nullable();
pub(crate) const MESSAGE: Col = Col::text("error_text").nullable();

pub(crate) const COUNTER_ID: Col = Col::text("id");
/// The last place that was given.
pub(crate) const LAST: Col = Col::int("last_place");
pub(crate) const SEEN: Col = Col::time("seen").nullable();

pub(crate) fn tables() -> [Table; 3] {
    let events = Table::new(EVENTS, Tenant::NoTenant)
        .key(ID)
        .column(NAME)
        .column(TENANT)
        .column(KEY)
        .column(DATA)
        .column(DEPTH)
        .made_now(MADE)
        .column(PLACE)
        .column(SERVICE)
        // The new ones, in the order they were stored; the tail; clean-up.
        .index(&[PLACE, MADE])
        // The backlog of one reader.
        .index(&[NAME, TENANT, PLACE])
        .index(&[TENANT, PLACE]);
    let deliveries = Table::new(DELIVERIES, Tenant::NoTenant)
        .key(ID)
        .column(EVENT)
        .column(LISTENER)
        .column(NAME)
        .column(TENANT)
        .column(KEY)
        .column(DATA)
        .column(DEPTH)
        .column(PLACE)
        .column(STATE)
        .column(TURN)
        .column(RUN_AT)
        .made_now(MADE)
        .column(ATTEMPT)
        .column(TRIES)
        .column(LEFT)
        .column(TOKEN)
        .column(LEASE)
        .column(FINISHED)
        .column(ERROR)
        .column(MESSAGE)
        .unique(&[EVENT, LISTENER])
        .index(&[LISTENER, STATE, TURN])
        // MySQL holds three texts in one index, and no more columns.
        .index(&[LISTENER, TENANT, KEY])
        .index(&[LISTENER, TENANT, TURN])
        .index(&[TENANT, STATE])
        .index(&[STATE, RUN_AT])
        .index(&[STATE, LEASE])
        .index(&[STATE, FINISHED]);
    let counter = Table::new(COUNTER, Tenant::NoTenant).key(COUNTER_ID).column(LAST).column(SEEN);
    [events, deliveries, counter]
}
