//! The tables and functions. The database module filters every row by tenant.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, add, change, count, find, put, remove};

pub(crate) const PREFS: &str = "v2_notify_prefs";
pub(crate) const NOTICES: &str = "v2_notify_notices";
/// One mail, SMS or push to one receiver.
pub(crate) const DELIVERIES: &str = "v2_notify_deliveries";

pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const USER: Col = Col::text("user_id");
pub(crate) const KIND: Col = Col::text("kind");
pub(crate) const WAYS: Col = Col::text("ways");
pub(crate) const KEY: Col = Col::text("dedupe");
pub(crate) const TITLE: Col = Col::text("title");
pub(crate) const BODY: Col = Col::text("body");
/// Whether the website shows it: the way "site".
pub(crate) const SHOWN: Col = Col::bool("shown");
pub(crate) const SEEN: Col = Col::bool("seen");
pub(crate) const MADE: Col = Col::time("made");
pub(crate) const NOTICE: Col = Col::uuid("notice");
pub(crate) const WAY: Col = Col::text("way");
pub(crate) const RECEIVER: Col = Col::text("receiver");
pub(crate) const STATE: Col = Col::text("state");
pub(crate) const REASON: Col = Col::text("reason");

pub(crate) const CHOOSE: Fun = Fun("choose");
pub(crate) const CHOICE: Fun = Fun("choice");
pub(crate) const FOUND: Fun = Fun("found");
pub(crate) const RECENT: Fun = Fun("recent");
pub(crate) const KEEP: Fun = Fun("keep");
pub(crate) const INBOX: Fun = Fun("inbox");
pub(crate) const READ: Fun = Fun("read");
/// Over one tenant at a time, as each call is.
pub(crate) const CLEAN: Fun = Fun("clean");
pub(crate) const QUEUE: Fun = Fun("queue");
/// Whether a notice is still there, for a mail job of an earlier release.
pub(crate) const NOTICE_THERE: Fun = Fun("notice_there");
pub(crate) const QUEUED: Fun = Fun("queued");
pub(crate) const DELIVERY: Fun = Fun("delivery");
pub(crate) const STEP: Fun = Fun("step");
pub(crate) const CLOSE: Fun = Fun("close");
pub(crate) const BAD: Fun = Fun("bad");
pub(crate) const CLEAN_SENT: Fun = Fun("clean_sent");

const A_USER: Arg = Arg::of("user", USER);
const A_KIND: Arg = Arg::of("kind", KIND);
const A_WAYS: Arg = Arg::of("ways", WAYS);
const A_KEY: Arg = Arg::of("key", KEY);
const A_ID: Arg = Arg::of("id", ID);
const A_TITLE: Arg = Arg::of("title", TITLE);
const A_BODY: Arg = Arg::of("body", BODY);
const A_SHOWN: Arg = Arg::of("shown", SHOWN);
const A_TIME: Arg = Arg::of("time", MADE);
const A_MANY: Arg = Arg::int("many");
const A_NOTICE: Arg = Arg::of("notice", NOTICE);
const A_WAY: Arg = Arg::of("way", WAY);
const A_RECEIVER: Arg = Arg::of("receiver", RECEIVER);
const A_FROM: Arg = Arg::of("from", STATE);
const A_STATE: Arg = Arg::of("state", STATE);
const A_REASON: Arg = Arg::of("reason", REASON);

pub(crate) fn tables() -> [Table; 3] {
    let prefs = Table::new(PREFS, Tenant::Column(TENANT))
        .key(ID)
        .column(USER)
        .column(KIND)
        .column(WAYS)
        .unique(&[USER, KIND]);
    let notices = Table::new(NOTICES, Tenant::Column(TENANT))
        .key(ID)
        .column(USER)
        .column(KIND)
        .column(KEY)
        .column(TITLE)
        .column(BODY)
        .column(SHOWN)
        .column(SEEN)
        .made_now(MADE)
        .unique(&[USER, KEY])
        .index(&[USER, MADE]);
    let deliveries = Table::new(DELIVERIES, Tenant::Column(TENANT))
        .key(ID)
        .column(USER)
        .column(NOTICE)
        .column(WAY)
        .column(RECEIVER)
        .column(TITLE)
        .column(BODY)
        .column(STATE)
        .column(REASON)
        .made_now(MADE)
        .index(&[WAY, MADE])
        .index(&[USER, MADE]);
    [prefs, notices, deliveries]
}

pub(crate) fn functions() -> Vec<Function> {
    let mut all = vec![
        Function::new(CHOOSE, &[A_ID, A_USER, A_KIND, A_WAYS])
            .then(
                put(PREFS, &[USER, KIND])
                    .set(ID.set(A_ID))
                    .set(USER.set(A_USER))
                    .set(KIND.set(A_KIND))
                    .set(WAYS.set(A_WAYS))
                    .update(WAYS.set(A_WAYS)),
            )
            .gives(&[ID]),
        Function::new(CHOICE, &[A_USER, A_KIND])
            .then(find(PREFS).when(USER.eq(A_USER)).when(KIND.eq(A_KIND)).limit(1))
            .gives(&[WAYS]),
        Function::new(FOUND, &[A_USER, A_KEY])
            .then(find(NOTICES).when(USER.eq(A_USER)).when(KEY.eq(A_KEY)).limit(1))
            .gives(&[ID]),
        Function::new(NOTICE_THERE, &[A_ID])
            .then(find(NOTICES).when(ID.eq(A_ID)).limit(1))
            .gives(&[ID]),
        Function::new(RECENT, &[A_USER, A_TIME])
            .then(count(NOTICES).when(USER.eq(A_USER)).when(MADE.gt(A_TIME)))
            .gives_count(),
        Function::new(KEEP, &[A_ID, A_USER, A_KIND, A_KEY, A_TITLE, A_BODY, A_SHOWN])
            .then(
                put(NOTICES, &[USER, KEY])
                    .set(ID.set(A_ID))
                    .set(USER.set(A_USER))
                    .set(KIND.set(A_KIND))
                    .set(KEY.set(A_KEY))
                    .set(TITLE.set(A_TITLE))
                    .set(BODY.set(A_BODY))
                    .set(SHOWN.set(A_SHOWN))
                    .set(SEEN.set(false)),
            )
            .gives(&[ID]),
        Function::new(INBOX, &[A_USER, A_MANY])
            .then(find(NOTICES).when(USER.eq(A_USER)).when(SHOWN.eq(true)).by(MADE.desc()).limit(A_MANY))
            .gives(&[ID, KIND, TITLE, BODY, SEEN, MADE]),
        Function::new(READ, &[A_USER, A_ID])
            .then(change(NOTICES).when(USER.eq(A_USER)).when(ID.eq(A_ID)).set(SEEN.set(true)))
            .gives_count(),
        Function::new(CLEAN, &[A_USER, A_TIME])
            .then(remove(NOTICES).when(USER.eq(A_USER)).when(MADE.lt(A_TIME)))
            .gives_count(),
    ];
    all.extend(deliveries());
    all.extend(crate::person::functions());
    all
}

fn deliveries() -> [Function; 7] {
    [
        Function::new(QUEUE, &[A_ID, A_USER, A_NOTICE, A_WAY, A_RECEIVER, A_TITLE, A_BODY, A_STATE, A_REASON])
            .then(
                add(DELIVERIES)
                    .set(ID.set(A_ID))
                    .set(USER.set(A_USER))
                    .set(NOTICE.set(A_NOTICE))
                    .set(WAY.set(A_WAY))
                    .set(RECEIVER.set(A_RECEIVER))
                    .set(TITLE.set(A_TITLE))
                    .set(BODY.set(A_BODY))
                    .set(STATE.set(A_STATE))
                    .set(REASON.set(A_REASON)),
            )
            .gives(&[ID]),
        Function::new(QUEUED, &[A_WAY, A_TIME])
            .then(count(DELIVERIES).when(WAY.eq(A_WAY)).when(MADE.gt(A_TIME)))
            .gives_count(),
        Function::new(DELIVERY, &[A_ID])
            .then(find(DELIVERIES).when(ID.eq(A_ID)).limit(1))
            .gives(&[RECEIVER, TITLE, BODY]),
        Function::new(STEP, &[A_ID, A_FROM, A_STATE])
            .then(change(DELIVERIES).when(ID.eq(A_ID)).when(STATE.eq(A_FROM)).set(STATE.set(A_STATE)))
            .gives_count(),
        Function::new(CLOSE, &[A_ID, A_STATE, A_REASON, A_RECEIVER, A_TITLE, A_BODY])
            .then(
                change(DELIVERIES)
                    .when(ID.eq(A_ID))
                    .set(STATE.set(A_STATE))
                    .set(REASON.set(A_REASON))
                    .set(RECEIVER.set(A_RECEIVER))
                    .set(TITLE.set(A_TITLE))
                    .set(BODY.set(A_BODY)),
            )
            .gives_count(),
        Function::new(BAD, &[A_USER, A_STATE, A_MANY])
            .then(find(DELIVERIES).when(USER.eq(A_USER)).when(STATE.eq(A_STATE)).by(MADE.desc()).limit(A_MANY))
            .gives(&[NOTICE, WAY, RECEIVER, REASON, MADE]),
        Function::new(CLEAN_SENT, &[A_USER, A_TIME])
            .then(remove(DELIVERIES).when(USER.eq(A_USER)).when(MADE.lt(A_TIME)))
            .gives_count(),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
        let made = v2_db_use::Schema::new("notify", &super::tables(), &super::functions());
        assert!(made.is_ok(), "{:?}", made.err());
    }
}
