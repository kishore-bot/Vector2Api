//! What the module `userdata` asks. A payment names who paid. It is a record of
//! charges, so it is shown and kept. With `[payments] keep_days` an erase notes
//! the wish, and the daily clean-up (`retention`) empties the names of the rows
//! that are older than that. A row is never removed: it stops the same payment
//! from being used twice.

use v2_db::json::time_text;
use v2_db_use::{Arg, Fun, Function, Param, Time, change, find, none, now, page};
use v2_sdk::{Call, Error, Work};
use v2_userdata_contract::{Ask, Shown, Source, erase_reply, export_reply, read_args, same};

use crate::core::Core;
use crate::errors::odd;
use crate::repo::State;
use crate::retention::now_micros;
use crate::store::{AMOUNT, ANSWER, ASSET, FORGET, ID, MADE, NETWORK, OPERATION, PAYER, PAYMENTS, PERSON, STATE, TENANT};

const PAID_BY: Fun = Fun("paid_by_person");
const NEWEST: Fun = Fun("newest_of_person");
const IDS_OF: Fun = Fun("ids_of_person");
const NOTE: Fun = Fun("note_the_erase");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_PERSON: Arg = Arg::of("person", PERSON);
const A_CURSOR: Arg = Arg::text("cursor").optional();
const A_IDS: Arg = Arg::of("ids", ID).list();
// A stored answer is up to 64 KiB.
const PART: i64 = 50;
pub(crate) const DAY: i64 = 86_400_000_000;

const KEPT: &str = "a record of charges: it must show what was paid, and by whom. Set [payments] keep_days \
                    to empty the names after that time";

const SOURCES: &[Source] = &[Source {
    table: "payments",
    kept: KEPT,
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
        // What was sent to this person for the money (`sent_only`).
        Shown::Maybe(ANSWER),
    ],
}];

pub(crate) fn functions() -> [Function; 4] {
    [
        // The erase needs no stored answers.
        Function::new(IDS_OF, &[A_TENANT, A_PERSON, A_CURSOR])
            .then(page(PAYMENTS, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(PERSON.eq(A_PERSON)).by(ID.asc()))
            .gives(&[ID, TENANT, PERSON]),
        Function::new(PAID_BY, &[A_TENANT, A_PERSON, A_CURSOR])
            .then(page(PAYMENTS, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(PERSON.eq(A_PERSON)).by(ID.asc()))
            .gives(&[ID, TENANT, PERSON, OPERATION, PAYER, AMOUNT, NETWORK, ASSET, STATE, MADE, ANSWER]),
        Function::new(NEWEST, &[A_TENANT, A_PERSON])
            .then(find(PAYMENTS).when(TENANT.eq(A_TENANT)).when(PERSON.eq(A_PERSON)).by(MADE.desc()).limit(1))
            .gives(&[TENANT, PERSON, MADE]),
        Function::new(NOTE, &[A_TENANT, A_PERSON, A_IDS])
            .then(
                change(PAYMENTS)
                    .when(ID.among(A_IDS))
                    .when(TENANT.eq(A_TENANT))
                    .when(PERSON.eq(A_PERSON))
                    .when(FORGET.eq(none()))
                    .set(FORGET.set(now())),
            )
            .gives_count(),
    ]
}

/// Why the rows stay, with the date until which the newest one is kept.
pub(crate) fn kept(keep_days: i64, newest: i64) -> String {
    let until = time_text(newest.saturating_add(keep_days.saturating_mul(DAY))).unwrap_or_default();
    format!(
        "a record of charges, kept until {}: after an erase the names are emptied then, the amounts stay",
        until.get(..10).unwrap_or("9999-12-31")
    )
}

/// The reason of a report for this person.
async fn reason(core: &Core, ask: &Ask) -> Result<String, Error> {
    let Some(days) = core.settings.keep_days else { return Ok(KEPT.to_owned()) };
    let args: [Param; 2] = [ask.tenant.as_str().into(), ask.user.as_str().into()];
    let mut newest = now_micros();
    for row in core.store.run(NEWEST, None, None, &args).await?.rows()? {
        if row.get::<String>(TENANT)? == ask.tenant && row.get::<String>(PERSON)? == ask.user {
            newest = row.get::<Time>(MADE)?.0;
        }
    }
    Ok(kept(days, newest))
}

/// Notes the wish on every row of exactly this person. A second run notes nothing.
async fn note(core: &Core, ask: &Ask) -> Result<(), Error> {
    let mut cursor: Option<String> = None;
    loop {
        let args: [Param; 3] = [ask.tenant.as_str().into(), ask.user.as_str().into(), cursor.into()];
        let (rows, next) = core.store.run(IDS_OF, None, None, &args).await?.page()?;
        let mut ids = Vec::with_capacity(rows.len());
        for row in &rows {
            if row.get::<String>(TENANT)? == ask.tenant && row.get::<String>(PERSON)? == ask.user {
                ids.push(row.get::<String>(ID)?);
            }
        }
        if !ids.is_empty() {
            let args: [Param; 3] = [ask.tenant.as_str().into(), ask.user.as_str().into(), ids.into()];
            core.store.run(NOTE, None, None, &args).await?.count()?;
        }
        match next {
            Some(next) => cursor = Some(next),
            None => return Ok(()),
        }
    }
}

/// An answer is stored before the money moves. Only that of a settled payment was
/// surely sent to the person; any other is left out.
fn sent_only(row: &mut String) -> Result<(), Error> {
    let mut read: serde_json::Value = serde_json::from_str(row).map_err(|_| odd("payments.person_export/1"))?;
    if read[STATE.name()] != State::Settled.word() {
        read[ANSWER.name()] = serde_json::Value::Null;
        *row = read.to_string();
    }
    Ok(())
}

/// `payments.person_export/1`. Off without settings: the app has no table then.
pub(crate) fn export(call: Call<std::sync::Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let ask = asked?;
        if !core.settings.on() {
            return Ok(export_reply(Vec::new(), None));
        }
        let (mut parts, next) = v2_userdata_contract::export(&core.store, SOURCES, &ask).await?;
        let why = reason(&core, &ask).await?;
        for part in &mut parts {
            part.kept.clone_from(&why);
            part.rows.iter_mut().try_for_each(sent_only)?;
        }
        Ok(export_reply(parts, next))
    })
}

/// `payments.person_erase/1`: removes nothing.
pub(crate) fn erase(call: Call<std::sync::Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let ask = asked?;
        if !core.settings.on() {
            return Ok(erase_reply(Vec::new(), None));
        }
        if core.settings.keep_days.is_some() {
            note(&core, &ask).await?;
        }
        let (removed, next) = v2_userdata_contract::erase(&core.store, SOURCES, &ask).await?;
        Ok(erase_reply(removed, next))
    })
}
