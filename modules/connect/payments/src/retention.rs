//! `[payments] keep_days`: once a day, the payments that an erase noted and that
//! are older than that forget who paid. The amounts, the transaction of the
//! receipt and the row stay. Every worker may run it: a row changes once.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use v2_db_use::{Arg, Fun, Function, Param, Time, change, find, none};
use v2_sdk::Error;

use crate::core::{Core, Shared};
use crate::person::DAY;
use crate::store::{ANSWER, FORGET, ID, MADE, PAYER, PAYMENTS, PERSON, RECEIPT};
use crate::wire;

const DUE: Fun = Fun("due_to_forget");
const EMPTY: Fun = Fun("forget_who_paid");
const A_BEFORE: Arg = Arg::of("before", MADE);
const A_ID: Arg = Arg::of("id", ID);
const A_RECEIPT: Arg = Arg::of("receipt", RECEIPT).optional();
const PART: i64 = 200;

const EVERY: Duration = Duration::from_secs(86_400);
const AFTER_FAULT: Duration = Duration::from_secs(600);

/// The stored answer may name the payer too, so it goes with the name.
pub(crate) fn functions() -> [Function; 2] {
    [
        Function::new(DUE, &[A_BEFORE])
            .then(
                find(PAYMENTS)
                    .when(FORGET.ne(none()))
                    .when(PERSON.ne(""))
                    .when(MADE.le(A_BEFORE))
                    .limit(PART),
            )
            .gives(&[ID, RECEIPT]),
        Function::new(EMPTY, &[A_ID, A_RECEIPT])
            .then(
                change(PAYMENTS)
                    .when(ID.eq(A_ID))
                    .when(PERSON.ne(""))
                    .set(PERSON.set(""))
                    .set(PAYER.set(""))
                    .set(ANSWER.set(none()))
                    .set(RECEIPT.set(A_RECEIPT)),
            )
            .gives_count(),
    ]
}

/// The receipt without the payer: the transaction stays as the proof of the charge.
pub(crate) fn without_payer(receipt: &str) -> Option<String> {
    let mut read = wire::decode(receipt)?;
    read.as_object_mut()?.remove("payer");
    Some(wire::encode(&read))
}

pub(crate) fn now_micros() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_micros());
    i64::try_from(since).unwrap_or(i64::MAX)
}

/// Rows made before this moment are old enough.
pub(crate) fn before(now: i64, keep_days: i64) -> i64 {
    now.saturating_sub(keep_days.saturating_mul(DAY))
}

async fn once(core: &Core, keep_days: i64) -> Result<(), Error> {
    let cutoff = before(now_micros(), keep_days);
    loop {
        let args: [Param; 1] = [Time(cutoff).into()];
        let mut changed = 0;
        for row in core.store.run(DUE, None, None, &args).await?.rows()? {
            let receipt = row.get::<Option<String>>(RECEIPT)?.as_deref().and_then(without_payer);
            let args: [Param; 2] = [row.get::<String>(ID)?.into(), receipt.as_deref().into()];
            changed += core.store.run(EMPTY, None, None, &args).await?.count()?;
        }
        // Each changed row is not due any more, so this comes to an end.
        if changed == 0 {
            return Ok(());
        }
    }
}

pub(crate) async fn serve(core: Shared, stop: impl Future<Output = ()>) {
    let Some(keep_days) = core.settings.keep_days else { return };
    tokio::pin!(stop);
    loop {
        let pause = match once(&core, keep_days).await {
            Ok(()) => EVERY,
            Err(error) => {
                core.warn(&format!(
                    "payments: old names were not emptied ({}). Run `vector2 migrate` when the column forget is missing",
                    error.code()
                ));
                AFTER_FAULT
            }
        };
        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(pause) => {}
        }
    }
}
