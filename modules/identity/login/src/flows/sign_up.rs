//! A new account by the person who wants it, and mail confirmation.

use crate::crypto;
use crate::fault::Fault;
use crate::flows::reset::{not_used, send_link, spawn_behind};
use crate::flows::session::{self, Tokens};
use crate::rules::lockout::Policy;
use crate::rules::{password, username};
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Account, Once, Purpose};

/// How long a confirmation code works.
const CONFIRM_SECONDS: i64 = 86400;
const NOTICE: Policy = Policy { free: 1, first: 86400, most: 86400 };
const BAD_CODE: Fault = Fault::Forbidden(
    "This code or password is wrong, or the code is expired or used. Set a password with \"forgot password\".",
);

/// A stored account, not yet in the store.
pub(crate) fn account(
    tenant: &str,
    name: String,
    hash: String,
    permissions: Vec<String>,
    confirmed: bool,
) -> Result<Account, Fault> {
    Ok(Account {
        id: crypto::random_id::<16>()?,
        tenant: tenant.to_owned(),
        username: name,
        password: hash,
        epoch: 0,
        permissions,
        enabled: true,
        confirmed,
        known: Vec::new(),
    })
}

/// `None`: the answer is "look in your mail", the same for a free and a taken name.
pub(crate) async fn sign_up(
    state: &std::sync::Arc<State>,
    name: &str,
    password: &Secret,
    key: Option<&str>,
) -> Result<Option<Tokens>, Fault> {
    let (true, Some(tenant)) = (state.config.sign_up, state.config.tenant.clone()) else {
        return Err(Fault::NotFound);
    };
    let name = username::normalize(name).ok_or_else(|| Fault::invalid(username::WRONG))?;
    if state.config.confirm_mail && !name.contains('@') {
        return Err(Fault::invalid("username: give your mail address"));
    }
    password::check_policy(password.expose())?;
    let hash = state.hashing.hash(password, state.cost()).await?;
    let confirmed = !state.config.confirm_mail;
    let account = account(&tenant, name, hash, state.config.permissions.clone(), confirmed)?;
    let added = state.store.add_account(&account).await?;
    if state.config.confirm_mail {
        spawn_behind(state, move |state| async move {
            match added {
                true => send_link(&state, &account, Purpose::Confirm, CONFIRM_SECONDS).await,
                false => taken_notice(&state, &account.username).await,
            }
        });
        return Ok(None);
    }
    if !added {
        return Err(Fault::Conflict("That username is taken."));
    }
    session::start(state, &account, key).await.map(Some)
}

async fn taken_notice(state: &State, name: &str) -> Result<(), Fault> {
    let Some(outbox) = &state.outbox else {
        return Ok(());
    };
    // Anybody can ask with any address: at most one such mail a day.
    let key = crypto::digest_hex(&format!("notice\n{name}"));
    if !state.store.attempt(&key, NOTICE, state.now()).await? {
        return Ok(());
    }
    let letter = crate::mail::Letter {
        to: name.to_owned(),
        subject: "You have an account already",
        text: Secret::new(
            "Somebody asked for a new account with your address. You have one already. If that was you, log in, or use \"forgot password\".\n"
                .to_owned(),
        ),
    };
    outbox.send(letter).await.map_err(|error| Fault::internal(format!("mail: {}", error.code())))
}

/// Confirms the account with the code of the mail AND the password, so a person
/// cannot confirm an account that somebody else made with their address.
pub(crate) async fn confirm(state: &State, code: &str, password: &Secret) -> Result<(), Fault> {
    if !state.config.confirm_mail {
        return Err(Fault::NotFound);
    }
    let once = take(state, code, Purpose::Confirm).await?.ok_or(BAD_CODE)?;
    let account = state.store.account(&once.user).await?.filter(|a| a.epoch == once.epoch);
    let account = account.ok_or(BAD_CODE)?;
    let checked = match state.hashing.check(password, Some(&account.password), state.cost()).await {
        Ok(checked) => checked,
        Err(fault) => return Err(not_used(state, &once, fault).await),
    };
    if !checked.matches || !state.store.set_confirmed(&account.id).await? {
        return Err(BAD_CODE);
    }
    Ok(())
}

/// Uses up a code of this purpose.
pub(crate) async fn take(state: &State, code: &str, purpose: Purpose) -> Result<Option<Once>, Fault> {
    if code.len() > 128 {
        return Ok(None);
    }
    let found = state.store.take_code(&crypto::digest_hex(code), state.now()).await?;
    Ok(found.filter(|once| once.purpose == purpose && once.expires > state.now()))
}
