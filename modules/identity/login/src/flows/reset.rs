//! "Forgot password", and the mails that are sent behind an answer.

use std::fmt;
use std::future::Future;
use std::sync::Arc;

use v2_sdk::Level;

use crate::crypto;
use crate::fault::Fault;
use crate::flows::api_keys::renew;
use crate::flows::ended::{ended, keep_until};
use crate::flows::gate::Gate;
use crate::flows::notices;
use crate::flows::sign_up::take;
use crate::mail::Letter;
use crate::rules::{password, username};
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Account, Once, Passkey, Purpose};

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
    // A stop of the app lets the mail go out.
    let hold = v2_sdk::hold();
    tokio::task::spawn_local(async move {
        let _hold = hold;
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
        address: String::new(),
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

/// Gives a code back that was taken for nothing: the server was too busy, so the
/// person can use the link once more. The fault stays the answer.
pub(crate) async fn not_used(state: &State, once: &Once, fault: Fault) -> Fault {
    if !matches!(state.store.add_code(once, MOST_LIVE, state.now()).await, Ok(true)) {
        (state.log)(Level::Warn, "login: a link was used up by a request that the server could not do");
    }
    fault
}

/// What the person is told after a reset.
pub(crate) struct Done {
    pub(crate) api_keys_ended: i64,
    /// They can still log in.
    pub(crate) passkeys: Vec<Passkey>,
}

/// Without the passkeys: what a person has is in no log.
impl fmt::Debug for Done {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Done").field("api_keys_ended", &self.api_keys_ended).finish_non_exhaustive()
    }
}

/// A new password with the code of a link, which works once. Ends every session
/// and every API key.
pub(crate) async fn reset(
    state: &Arc<State>,
    code: &str,
    new: &Secret,
    address: Option<&str>,
) -> Result<Done, Fault> {
    if state.config.reset_url.is_none() {
        return Err(Fault::NotFound);
    }
    // Checked first, so a weak password does not use up the link.
    password::check_policy(new.expose())?;
    let once = take(state, code, Purpose::Reset).await?.ok_or(BAD_LINK)?;
    let account = state.store.account(&once.user).await?.filter(|a| a.enabled && a.epoch == once.epoch);
    let account = account.ok_or(BAD_LINK)?;
    let hash = match state.hashing.hash(new, state.cost()).await {
        Ok(hash) => hash,
        Err(fault) => return Err(not_used(state, &once, fault).await),
    };
    // The link came by mail, so the address is the person's: this confirms it too.
    let changed = state.store.reset_password(&account.id, account.epoch, &hash, keep_until(state)).await?;
    let changed = changed.ok_or(BAD_LINK)?;
    // The reset is stored: from here on nothing turns it into a failure.
    ended(state, &account.id, account.epoch + 1);
    let done = Done { api_keys_ended: changed.keys_ended, passkeys: changed.passkeys };
    // The mail is queued before anything waits: a client that hangs up here must
    // not stop it.
    notices::reset(state, &account, &done);
    renew(state).await;
    if Gate::clear(&*state.store, &account.username, address).await.is_err() {
        (state.log)(Level::Warn, "login: the lock of a reset account was not opened");
    }
    Ok(done)
}
