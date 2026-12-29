//! The waits of a migration: for the lock of another machine, and for the lock of
//! a table that the traffic holds.

use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};

use crate::error::Error;
use crate::options::Options;
use crate::postgres as pg;
use crate::sql::Sql;
use crate::state::{exec, yes};

/// A transaction that only met a lock is tried again this often.
const AGAIN: u32 = 5;
const FIRST_POLL: Duration = Duration::from_millis(100);
const LONGEST_POLL: Duration = Duration::from_secs(1);
const FIRST_PAUSE_MS: u64 = 250;

/// Takes the migration lock. Waits up to `wait` while another connection has it.
/// The waited time is counted from the pauses, so a test needs no clock.
pub(crate) async fn acquire<S: Sql>(sql: &mut S, wait: Duration) -> Result<(), Error> {
    let mut waited = Duration::ZERO;
    let mut poll = FIRST_POLL;
    loop {
        if yes(&exec(sql, pg::LOCK, &[]).await?) {
            return Ok(());
        }
        if waited >= wait {
            return Err(Error::Busy);
        }
        let pause = poll.min(wait - waited);
        sql.pause(pause).await;
        waited += pause;
        poll = (poll * 2).min(LONGEST_POLL);
    }
}

/// Gives the lock back. A failure is not reported: the lock ends with the connection.
pub(crate) async fn release<S: Sql>(sql: &mut S) {
    let _ = sql.rows(pg::UNLOCK, &[]).await;
}

/// Runs `work` in a transaction with a short `lock_timeout`, so a waiting `ALTER`
/// never holds up the traffic behind it for long. When only the lock was in the
/// way, everything is rolled back and tried again after a growing random pause.
pub(crate) async fn transaction<S, T>(
    sql: &mut S,
    options: &Options,
    mut work: impl AsyncFnMut(&mut S) -> Result<T, Error>,
) -> Result<T, Error>
where
    S: Sql,
{
    let limit = pg::local_lock_timeout(options.lock_timeout.as_millis());
    let mut tries = 0;
    loop {
        exec(sql, pg::BEGIN, &[]).await?;
        let result = match exec(sql, &limit, &[]).await {
            Ok(_) => work(sql).await,
            Err(error) => Err(error),
        };
        let result = match result {
            Ok(value) => exec(sql, pg::COMMIT, &[]).await.map(|_| value),
            Err(error) => Err(error),
        };
        let error = match result {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let _ = exec(sql, pg::ROLLBACK, &[]).await;
        let locked = matches!(&error, Error::Database(text) if sql.is_lock_error(text));
        if !locked {
            return Err(error);
        }
        if tries == AGAIN {
            return Err(Error::Locked);
        }
        sql.pause(backoff(tries)).await;
        tries += 1;
    }
}

/// 250 ms, doubled each time, plus up to as much again by chance, so that two
/// machines do not meet again and again.
fn backoff(tries: u32) -> Duration {
    let base = FIRST_PAUSE_MS << tries.min(6);
    let mut bytes = [0_u8; 4];
    let chance = SystemRandom::new()
        .fill(&mut bytes)
        .map_or(0, |()| u64::from(u32::from_le_bytes(bytes)) % base);
    Duration::from_millis(base + chance)
}
