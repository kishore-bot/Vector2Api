use std::fmt::Write as _;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio::time::{Duration, Instant, sleep_until, timeout_at};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::State;
use crate::store::{ACQUIRE, FENCE, HELD, PEEK, RELEASE, RENEW};

const MAX_SECONDS: i64 = 3600;
const MAX_WAIT_MS: i64 = 60_000;
const MAX_NAME: usize = 256;
const POLL: Duration = Duration::from_millis(100);

fn invalid(message: &'static str) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn timed_out() -> Error {
    Error::refused("E_UNAVAILABLE", "the database did not confirm the lock in time")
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
        let args = [key.into(), token.as_str().into(), seconds.into()];
        let started = Instant::now();
        let deadline = started + Duration::from_millis(wait.unsigned_abs());
        let per_try = Duration::from_millis((seconds.unsigned_abs() * 250).min(5000));
        loop {
            let now = Instant::now();
            let limit = if wait == 0 { now + per_try } else { deadline.min(now + per_try) };
            let call = state.store.run(ACQUIRE, None, None, &args);
            match timeout_at(limit, call).await.map_err(|_| timed_out())? {
                Ok(answer) => {
                    let fence: i64 = answer.row()?.get(FENCE)?;
                    let waited = (now - started).as_millis() as i64;
                    return Ok(Val::list([Val::Text(token), Val::Int(fence), Val::Int(waited)]).into());
                }
                Err(error) if error.code() == HELD => {}
                Err(error) => return Err(error),
            }
            if wait == 0 || Instant::now() + POLL >= deadline {
                return Err(Error::refused("E_CONFLICT", "the named lease is held"));
            }
            sleep_until(Instant::now() + POLL).await;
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
        let values = [key.into(), token.into(), fence.into()];
        let released = state.store.run(RELEASE, None, None, &values).await?.count()?;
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
