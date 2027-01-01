//! Paid calls that a crash cut off, or whose settlement was not confirmed. Nobody
//! settles or frees them by itself: it is not known whether the method ran or the
//! money moved. A warning names them, at the start and then once an hour, until a
//! person has looked.

use std::future::Future;
use std::time::Duration;

use v2_db_use::{Arg, Fun, Function, Param, Time, find};
use v2_sdk::Error;

use crate::core::{Core, Shared};
use crate::retention::now_micros;
use crate::store::{ID, MADE, PAYMENTS, STATE};

const STUCK: Fun = Fun("stuck_payments");
const A_STATES: Arg = Arg::of("states", STATE).list();
const A_BEFORE: Arg = Arg::of("before", MADE);
/// The states that no call ends by itself.
const STATES: [&str; 4] = ["claimed", "ran", "settling", "unknown"];
/// The most ids of one warning.
const MOST: usize = 20;
const HOUR: Duration = Duration::from_secs(3600);

pub(crate) fn functions() -> [Function; 1] {
    [Function::new(STUCK, &[A_STATES, A_BEFORE])
        .then(
            find(PAYMENTS)
                .when(STATE.among(A_STATES))
                .when(MADE.le(A_BEFORE))
                .by(MADE.asc())
                .limit(MOST as i64 + 1),
        )
        .gives(&[ID, STATE, MADE])]
}

fn age(micros: i64) -> String {
    match micros / 1_000_000 {
        seconds if seconds < 7200 => format!("{} min", seconds / 60),
        seconds if seconds < 172_800 => format!("{} h", seconds / 3600),
        seconds => format!("{} days", seconds / 86_400),
    }
}

/// The text of the warning for `(id, state, made)` rows, the oldest first.
fn warning(rows: &[(String, String, i64)], now: i64) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let named: Vec<String> = rows
        .iter()
        .take(MOST)
        .map(|(id, state, made)| format!("{id} ({state}, {})", age(now.saturating_sub(*made))))
        .collect();
    let more = if rows.len() > MOST { " and more" } else { "" };
    Some(format!(
        "payments: paid calls wait for a person (docs/payments.md): {}{more}",
        named.join(", ")
    ))
}

/// Looks once, and says what it found.
async fn once(core: &Core, older: i64) -> Result<bool, Error> {
    let now = now_micros();
    let states: Vec<String> = STATES.map(str::to_owned).into();
    let args: [Param; 2] = [states.into(), Time(now.saturating_sub(older)).into()];
    let mut rows = Vec::new();
    for row in core.store.run(STUCK, None, None, &args).await?.rows()? {
        rows.push((row.get::<String>(ID)?, row.get::<String>(STATE)?, row.get::<Time>(MADE)?.0));
    }
    let said = warning(&rows, now);
    if let Some(text) = &said {
        core.warn(text);
    }
    Ok(said.is_some())
}

pub(crate) async fn serve(core: Shared, stop: impl Future<Output = ()>) {
    // Longer than any call that still runs.
    let older = Duration::from_secs(core.settings.margin().unsigned_abs() + 60);
    let micros = i64::try_from(older.as_micros()).unwrap_or(i64::MAX);
    tokio::pin!(stop);
    let mut first = true;
    loop {
        let pause = match once(&core, micros).await {
            // A call that was cut off just before this start is old enough soon.
            Ok(false) if first => older,
            Ok(_) => HOUR,
            Err(error) => {
                core.warn(&format!("payments: cut off payments could not be looked for ({})", error.code()));
                HOUR
            }
        };
        first = false;
        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(pause) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{STATES, warning};
    use crate::repo::State;

    #[test]
    fn every_state_that_only_a_person_ends_is_looked_for() {
        for state in [State::Claimed, State::Ran, State::Settling, State::Unknown] {
            assert!(STATES.contains(&state.word()), "{}", state.word());
        }
    }

    #[test]
    fn a_warning_names_at_most_20_with_state_and_age() {
        assert_eq!(warning(&[], 0), None);
        let hour = 3_600_000_000;
        let rows: Vec<_> = (0..21).map(|at| (format!("id{at:02}"), "ran".to_owned(), 0)).collect();
        let text = warning(&rows, 5 * hour).expect("a warning");
        assert!(text.contains("id00 (ran, 5 h)") && text.contains("id19") && text.ends_with(" and more"), "{text}");
        assert!(!text.contains("id20"), "{text}");
        let one = warning(&rows[..1], 90 * 1_000_000).expect("a warning");
        assert!(one.ends_with("id00 (ran, 1 min)"), "{one}");
    }
}
