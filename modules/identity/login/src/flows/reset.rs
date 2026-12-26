//! "Forgot password", and the mails that are sent behind an answer.

use std::future::Future;
use std::sync::Arc;

use v2_sdk::Level;

use crate::crypto;
use crate::fault::Fault;
use crate::flows::gate::Gate;
use crate::flows::sign_up::take;
use crate::mail::Letter;
use crate::rules::{password, username};
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Account, Once, Purpose};

const RESET_SECONDS: i64 = 1800;
/// Links that work at the same time, so nobody can flood a mail box.
pub(crate) const MOST_LIVE: i64 = 3;
const BAD_LINK: Fault = Fault::Forbidden("This reset link is wrong, expired or used. Ask for a new one.");

/// Runs work after the answer, so the time of the answer says nothing. When too
/// much waits already, the work is dropped and the person asks again.
pub(crate) fn spawn_behind<F, W>(state: &Arc<State>, work: F)
where
    F: FnOnce(Arc<State>) -> W,
    W: Future<Output = Result<(), Fault>> + 'static,
{
    let Ok(seat) = Arc::clone(&state.behind).try_acquire_owned() else {
        (state.log)(Level::Warn, "login: too many mails wait; one was not sent");
        return;
    };
    let work = work(Arc::clone(state));
    let log = Arc::clone(&state.log);
    tokio::task::spawn_local(async move {
        let _seat = seat;
        if let Err(fault) = work.await {
            log(Level::Error, &format!("login: a mail was not sent: {}", fault.code()));
        }
    });
}

/// A code and the mail with its link.
pub(crate) async fn send_link(state: &State, account: &Account, purpose: Purpose, seconds: i64) -> Result<(), Fault> {
    let (url, subject, ask) = match purpose {
        Purpose::Confirm => (&state.config.confirm_url, "Confirm your account", "Confirm your new account here"),
        _ => (&state.config.reset_url, "Set a new password", "Set a new password here"),
    };
    let (Some(url), Some(outbox)) = (url, &state.outbox) else {
        return Ok(());
    };
    let code = Secret::new(crypto::random_token::<32>()?);
    let now = state.now();
    let once = Once {
        id: crypto::digest_hex(code.expose()),
        user: account.id.clone(),
        purpose,
        epoch: account.epoch,
        expires: now + seconds,
    };
    if !state.store.add_code(&once, MOST_LIVE, now).await? {
        return Ok(());
    }
    // After the #, so the code reaches no server log.
    let text = format!(
        "{ask}:\n{url}#token={}\n\nIf you did not ask for this, ignore this mail.\n",
        code.expose()
    );
    let letter = Letter { to: account.username.clone(), subject, text: Secret::new(text) };
    outbox.send(letter).await.map_err(|error| Fault::internal(format!("mail: {}", error.code())))
}

/// The same answer for every name; the lookup and the mail come after it.
pub(crate) fn forgot(state: &Arc<State>, name: &str) -> Result<(), Fault> {
    if state.config.reset_url.is_none() {
        return Err(Fault::NotFound);
    }
    let name = username::normalize(name).filter(|name| name.contains('@'));
    spawn_behind(state, move |state| async move {
        let Some(name) = name else {
            return Ok(());
        };
        match state.store.account_by_name(&name).await? {
            Some(account) if account.enabled => {
                send_link(&state, &account, Purpose::Reset, RESET_SECONDS).await
            }
            _ => Ok(()),
        }
    });
    Ok(())
}

/// A new password with the code of a link, which works once. Ends every session.
pub(crate) async fn reset(state: &State, code: &str, new: &Secret, address: Option<&str>) -> Result<(), Fault> {
    if state.config.reset_url.is_none() {
        return Err(Fault::NotFound);
    }
    // Checked first, so a weak password does not use up the link.
    password::check_policy(new.expose())?;
    let once = take(state, code, Purpose::Reset).await?.ok_or(BAD_LINK)?;
    let account = state.store.account(&once.user).await?.filter(|a| a.enabled && a.epoch == once.epoch);
    let account = account.ok_or(BAD_LINK)?;
    let hash = state.hashing.hash(new, state.cost()).await?;
    if !state.store.set_password(&account.id, account.epoch, &hash).await? {
        return Err(BAD_LINK);
    }
    // The link came by mail, so the address is the person's.
    if !account.confirmed {
        state.store.set_confirmed(&account.id).await?;
    }
    Gate::clear(&*state.store, &account.username, address).await
}
