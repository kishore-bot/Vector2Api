//! The tables. Endpoints are filtered by tenant by the database module. The other
//! tables are cleaned over all tenants (and a sender is found before its tenant
//! is known), so their functions name the tenant in each condition.

use v2_db_use::{Col, Table, Tenant};

pub(crate) const ENDPOINTS: &str = "v2_hook_endpoints";
pub(crate) const EVENTS: &str = "v2_hook_events";
pub(crate) const DELIVERIES: &str = "v2_hook_deliveries";
pub(crate) const SENDERS: &str = "v2_hook_senders";
pub(crate) const RECEIVED: &str = "v2_hook_received";

pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const URL: Col = Col::text("url");
pub(crate) const TYPES: Col = Col::text("types");
pub(crate) const SECRET: Col = Col::text("secret");
pub(crate) const OLD_SECRET: Col = Col::text("old_secret").nullable();
pub(crate) const OLD_UNTIL: Col = Col::time("old_until").nullable();
pub(crate) const ACTIVE: Col = Col::bool("active");
pub(crate) const FAILURES: Col = Col::int("failures");
pub(crate) const PAUSED_UNTIL: Col = Col::time("paused_until").nullable();
pub(crate) const LAST_ERROR: Col = Col::text("last_error");
pub(crate) const MADE: Col = Col::time("made");
pub(crate) const KIND: Col = Col::text("kind");
/// The user that the event tells about, so that an erase finds it.
pub(crate) const PERSON: Col = Col::text("person").nullable();
pub(crate) const BODY: Col = Col::text("body");
pub(crate) const ENDPOINT: Col = Col::text("endpoint");
pub(crate) const EVENT: Col = Col::text("event");
pub(crate) const TRIES: Col = Col::int("tries");
pub(crate) const STATE: Col = Col::text("state");
pub(crate) const STATUS: Col = Col::int("status");
pub(crate) const NAME: Col = Col::text("name");
pub(crate) const SENDER: Col = Col::text("sender");
pub(crate) const MESSAGE: Col = Col::text("message");

pub(crate) const WAITING: &str = "waiting";
pub(crate) const DONE: &str = "done";
pub(crate) const DEAD: &str = "dead";

pub(crate) fn tables() -> [Table; 5] {
    let endpoints = Table::new(ENDPOINTS, Tenant::Column(TENANT))
        .key(ID)
        .column(URL)
        .column(TYPES)
        .column(SECRET)
        .column(OLD_SECRET)
        .column(OLD_UNTIL)
        .column(ACTIVE)
        .column(FAILURES)
        .column(PAUSED_UNTIL)
        .column(LAST_ERROR)
        .made_now(MADE);
    let events = Table::new(EVENTS, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(KIND)
        .column(BODY)
        .column(PERSON)
        .made_now(MADE)
        .index(&[MADE])
        .index(&[TENANT, PERSON]);
    let deliveries = Table::new(DELIVERIES, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(ENDPOINT)
        .column(EVENT)
        .column(TRIES)
        .column(STATE)
        .column(STATUS)
        .column(LAST_ERROR)
        .made_now(MADE)
        .index(&[TENANT, STATE, MADE])
        .index(&[STATE, MADE]);
    let senders = Table::new(SENDERS, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(NAME)
        .column(SECRET)
        .column(OLD_SECRET)
        .column(OLD_UNTIL)
        .made_now(MADE)
        .unique(&[TENANT, NAME]);
    // The unique rule is what takes a message only once.
    let received = Table::new(RECEIVED, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(SENDER)
        .column(MESSAGE)
        .column(BODY)
        .made_now(MADE)
        .unique(&[SENDER, MESSAGE])
        .index(&[MADE]);
    [endpoints, events, deliveries, senders, received]
}
