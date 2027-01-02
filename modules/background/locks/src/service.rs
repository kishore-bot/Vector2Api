use std::fmt::Write as _;
use std::sync::{Arc, PoisonError};

use sha2::{Digest, Sha256};
use tokio::time::{Duration, Instant, sleep_until, timeout_at};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::State;
use crate::store::{ACQUIRE, FENCE, GIVE_BACK, HELD, PEEK, RELEASE, RENEW};

const MAX_SECONDS: i64 = 3600;
const MAX_WAIT_MS: i64 = 60_000;
const MAX_NAME: usize = 256;
const POLL: Duration = Duration::from_millis(100);
/// Leases to give back that are kept in mind. More than that end by their time.
const MOST_OWED: usize = 1024;
/// How long one try to give a lease back may take, and the pause after a failed one.
const SETTLE: Duration = Duration::from_secs(5);
const SETTLE_AGAIN: Duration = Duration::from_millis(500);

/// A lease whose confirmation did not come: the database may hold it for nobody.
pub(crate) struct Owed {
    key: String,
    token: String,
    /// By then it has ended by itself.
    ends: Instant,
}

fn invalid(message: &'static str) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn timed_out() -> Error {
    Error::refused("E_UNAVAILABLE", "the database did not confirm the lock in time")
}

fn held() -> Error {
    Error::refused("E_CONFLICT", "the named lease is held")
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn key(tenant: &str, name: &str) -> String {
    let mut digest = Sha256::new();
    digest.update((tenant.len() as u64).to_be_bytes());
    digest.update(tenant.as_bytes());
    digest.update(name.as_bytes());
    hex(&digest.finalize())
}

/// A lock of all tenants needs no caller: a scheduled job has none.
fn scope<'a>(state: &State, args: &Args<'a>) -> Result<&'a str, Error> {
    if state.global {
        return Ok("");
    }
    if args.is_null(0) {
        return Err(Error::refused(
            "E_UNAUTHORIZED",
            "a lock belongs to the tenant of the caller, and nobody is signed in here. For work of the whole app set [locks] global = true",
        ));
    }
    let tenant = args.list(0)?.text(1)?;
    if tenant.is_empty() || tenant.len() > MAX_NAME || tenant.chars().any(char::is_control) {
        return Err(Error::refused("E_FORBIDDEN", "a lock needs the tenant of a signed-in caller"));
    }
    Ok(tenant)
}

fn target(state: &State, args: &Args<'_>) -> Result<String, Error> {
    let tenant = scope(state, args)?;
    let name = args.text(1)?;
    if name.trim().is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(invalid("a lock name needs 1 to 256 bytes and no control characters"));
    }
    Ok(key(tenant, name))
}

fn seconds(args: &Args<'_>, index: usize) -> Result<i64, Error> {
    let seconds = args.int(index)?;
    (1..=MAX_SECONDS).contains(&seconds).then_some(seconds)
        .ok_or_else(|| invalid("lease seconds must be a whole number from 1 to 3600"))
}

pub(crate) fn load(call: Call<Arc<State>>) -> Work {
    let state = Arc::clone(call.instance());
    Box::pin(async move {
        state.store.load().await?;
        Ok(Reply::Nothing)
    })
}

pub(crate) fn ready(call: Call<Arc<State>>) -> Work {
    let state = Arc::clone(call.instance());
    Box::pin(async move {
        state.store.run(PEEK, None, None, &[]).await
            .map_err(|_| Error::failed("not_ready", "locks: the lease table cannot be read. Run vector2 migrate"))?;
        Ok(Reply::Nothing)
    })
}

pub(crate) fn acquire(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let key = target(state, &args)?;
        let seconds = seconds(&args, 2)?;
        let wait = args.int(3)?;
        if !(0..=MAX_WAIT_MS).contains(&wait) {
            return Err(invalid("lock wait must be from 0 to 60000 milliseconds"));
        }
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| Error::failed("E_INTERNAL", "the system gave no lease token"))?;
        let token = hex(&random);
        let args = [key.as_str().into(), token.as_str().into(), seconds.into()];
        let started = Instant::now();
        let deadline = started + Duration::from_millis(wait.unsigned_abs());
        let per_try = Duration::from_millis((seconds.unsigned_abs() * 250).min(5000));
        let Some(place) = state.lines.stand(&key) else {
            return Err(Error::refused("E_UNAVAILABLE", "too many calls wait for locks, try again later"));
        };
        // Somebody of this process takes it at this moment: it is not free for us.
        let Some(_turn) = place.turn((wait > 0).then_some(deadline)).await else { return Err(held()) };
        loop {
            let now = Instant::now();
            let limit = if wait == 0 { now + per_try } else { deadline.min(now + per_try) };
            let call = state.store.run(ACQUIRE, None, None, &args);
            match timeout_at(limit, call).await.unwrap_or_else(|_| Err(timed_out())) {
                Ok(answer) => {
                    let fence: i64 = answer.row()?.get(FENCE)?;
                    let waited = (now - started).as_millis() as i64;
                    return Ok(Val::list([Val::Text(token), Val::Int(fence), Val::Int(waited)]).into());
                }
                Err(error) if error.code() == HELD => {}
                Err(error) => {
                    // Written or not, nobody here can know: a commit is not taken back.
                    let ends = Instant::now() + Duration::from_secs(seconds.unsigned_abs());
                    owe(state, Owed { key: key.clone(), token, ends });
                    return Err(error);
                }
            }
            if wait == 0 || Instant::now() + POLL >= deadline {
                return Err(held());
            }
            place.rest(Instant::now() + POLL).await;
        }
    })
}

fn owe(state: &State, one: Owed) {
    let mut owed = state.owed.lock().unwrap_or_else(PoisonError::into_inner);
    if owed.len() < MOST_OWED {
        owed.push(one);
    }
}

/// Gives back what failed calls of `locks.acquire/1` may have left. The face asks for it
/// after such an error, and nobody waits for the answer.
pub(crate) fn settle(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        loop {
            let one = state.owed.lock().unwrap_or_else(PoisonError::into_inner).pop();
            let Some(one) = one else { return Ok(Reply::Nothing) };
            let values = [one.key.as_str().into(), one.token.as_str().into()];
            while Instant::now() < one.ends {
                let limit = one.ends.min(Instant::now() + SETTLE);
                // A change that waits for the late commit of the lease comes after it.
                if let Ok(Ok(_)) = timeout_at(limit, state.store.run(GIVE_BACK, None, None, &values)).await {
                    state.lines.freed(&one.key);
                    break;
                }
                sleep_until(Instant::now() + SETTLE_AGAIN).await;
            }
        }
    })
}

fn owner<'a>(args: &Args<'a>) -> Result<(&'a str, i64), Error> {
    let token = args.text(2)?;
    let fence = args.int(3)?;
    if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) || fence <= 0 {
        return Err(invalid("use the token and fencing number returned by the lease"));
    }
    Ok((token, fence))
}

pub(crate) fn renew(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let key = target(state, &args)?;
        let (token, fence) = owner(&args)?;
        let seconds = seconds(&args, 4)?;
        let values = [key.into(), token.into(), fence.into(), seconds.into()];
        let renewed = state.store.run(RENEW, None, None, &values).await?.count()?;
        Ok(Val::Bool(renewed == 1).into())
    })
}

pub(crate) fn release(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let key = target(state, &args)?;
        let (token, fence) = owner(&args)?;
        let values = [key.as_str().into(), token.into(), fence.into()];
        let released = state.store.run(RELEASE, None, None, &values).await?.count()?;
        state.lines.freed(&key);
        Ok(Val::Bool(released == 1).into())
    })
}

#[cfg(test)]
mod tests {
    use super::key;

    #[test]
    fn scope_and_name_are_part_of_the_exact_lease_key() {
        assert_eq!(key("ab", "c"), key("ab", "c"));
        assert_ne!(key("ab", "c"), key("a", "bc"));
        assert_ne!(key("Tenant", "report"), key("tenant", "report"));
        assert_ne!(key("tenant", "report"), key("", "report"));
    }
}
