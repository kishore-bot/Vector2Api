//! Passkeys: challenges that work once, and the stored public keys.

use crate::crypto;
use crate::fault::Fault;
use crate::flows::gate::address_mark;
use crate::flows::session::{self, Tokens};
use crate::flows::sign_in::{CODE_NEEDED, proven};
use crate::flows::sign_up::take;
use crate::flows::{Caller, full_account, own, two_step};
use crate::rules::webauthn::{self, Credential, Site};
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Added, Once, Passkey, Purpose};

const MOST_PASSKEYS: i64 = 20;
const MOST_WAITING: i64 = 5;
/// The most login challenges of all callers that wait at once.
pub(crate) const MOST_LOGINS: i64 = 10_000;
/// The most of them of one address; its oldest goes first.
pub(crate) const MOST_PER_ADDRESS: usize = 20;
const SECONDS: i64 = 300;
const REFUSED: Fault = Fault::Forbidden("This passkey was not accepted.");

#[derive(Debug)]
pub(crate) struct Challenge {
    pub(crate) challenge: String,
    pub(crate) rp_id: String,
    /// The user handle of a new passkey. "" for a login.
    pub(crate) user_id: String,
}

/// The answer of `navigator.credentials.get`, each part base64url.
pub(crate) struct Assertion<'a> {
    pub(crate) credential_id: &'a str,
    pub(crate) client_data: &'a str,
    pub(crate) authenticator_data: &'a str,
    pub(crate) signature: &'a str,
}

fn on(state: &State) -> Result<(), Fault> {
    if state.config.passkeys.is_empty() { Err(Fault::NotFound) } else { Ok(()) }
}

fn site(state: &State) -> Site<'_> {
    Site { rp_id: &state.config.passkeys, origins: &state.config.origins }
}

async fn challenge(
    state: &State,
    user: &str,
    purpose: Purpose,
    epoch: i64,
    address: Option<&str>,
) -> Result<Challenge, Fault> {
    let challenge = crypto::random_token::<32>()?;
    let now = state.now();
    let once = Once {
        id: crypto::digest_hex(&challenge),
        user: user.to_owned(),
        purpose,
        epoch,
        expires: now + SECONDS,
        address: address.map(crypto::digest_hex).unwrap_or_default(),
    };
    let added = match purpose {
        Purpose::Login => state.store.add_login_code(&once, MOST_LOGINS, MOST_PER_ADDRESS, now).await?,
        _ => state.store.add_code(&once, MOST_WAITING, now).await?,
    };
    if !added {
        return Err(Fault::Unavailable("Too many passkey requests wait. Try again in a few minutes."));
    }
    Ok(Challenge { challenge, rp_id: state.config.passkeys.clone(), user_id: user.to_owned() })
}

/// The challenge for a new passkey. The password is asked, and with two-step
/// login a code too: a passkey logs in without one, so a stolen access token and
/// the password must not be enough to add it.
pub(crate) async fn register_options(
    state: &State,
    caller: &Caller,
    password: &Secret,
    code: &str,
    address: Option<&str>,
) -> Result<Challenge, Fault> {
    on(state)?;
    full_account(caller)?;
    let account = proven(state, caller, password, address).await?;
    let purpose = registration(state, &account.id).await?;
    if purpose == Purpose::RegisterCoded {
        if code.is_empty() {
            return Err(Fault::Forbidden(CODE_NEEDED));
        }
        let known = address.map(address_mark).is_some_and(|mark| account.known.contains(&mark));
        two_step::prove(state, &account, code, address, known).await?;
    }
    challenge(state, &account.id, purpose, account.epoch, None).await
}

/// What a challenge for a new passkey of this account is for. `register` asks
/// again, so one that was given without a code ends when two-step is turned on.
async fn registration(state: &State, user: &str) -> Result<Purpose, Fault> {
    Ok(if two_step::is_on(state, user).await? { Purpose::RegisterCoded } else { Purpose::Register })
}

pub(crate) async fn register(
    state: &State,
    caller: &Caller,
    name: &str,
    client_data: &str,
    attestation: &str,
) -> Result<Passkey, Fault> {
    on(state)?;
    full_account(caller)?;
    let account = own(state, caller).await?;
    let name = name.trim();
    // The name goes into a mail: no new lines.
    if !(1..=64).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(Fault::invalid("name: 1 to 64 characters, on one line"));
    }
    let client = webauthn::decode(client_data).ok_or(REFUSED)?;
    let signed = webauthn::challenge_of(&client).ok_or(REFUSED)?;
    let purpose = registration(state, &account.id).await?;
    let once = take(state, &signed, purpose).await?;
    let once = once.filter(|once| once.user == account.id && once.epoch == account.epoch).ok_or(REFUSED)?;
    let attestation = webauthn::decode(attestation).ok_or(REFUSED)?;
    let made = webauthn::registration(&client, &attestation, &signed, &site(state)).ok_or(REFUSED)?;
    let passkey = Passkey {
        id: crypto::hex(&crypto::sha256(&made.id)),
        user: account.id,
        name: name.to_owned(),
        algorithm: made.algorithm,
        public_key: crypto::hex(&made.public_key),
        counter: i64::from(made.counter),
        added: state.now(),
        last_used: 0,
    };
    // The epoch of the challenge: a password reset since then refuses it.
    match state.store.add_passkey(&passkey, once.epoch, MOST_PASSKEYS).await? {
        Added::Yes => Ok(passkey),
        Added::Taken => Err(Fault::Conflict("This passkey is registered already.")),
        Added::Full => Err(Fault::Conflict("A user has at most 20 passkeys.")),
    }
}

pub(crate) async fn list(state: &State, caller: &Caller) -> Result<Vec<Passkey>, Fault> {
    on(state)?;
    full_account(caller)?;
    let account = own(state, caller).await?;
    Ok(state.store.passkeys_of(&account.id).await?)
}

pub(crate) async fn remove(state: &State, caller: &Caller, id: &str) -> Result<(), Fault> {
    on(state)?;
    full_account(caller)?;
    let account = own(state, caller).await?;
    if id.len() > 64 || !state.store.remove_passkey(&account.id, id).await? {
        return Err(Fault::NotFound);
    }
    Ok(())
}

pub(crate) async fn login_options(state: &State, address: Option<&str>) -> Result<Challenge, Fault> {
    on(state)?;
    challenge(state, "", Purpose::Login, 0, address).await
}

/// A passkey is the whole login: no password and no code. There is nothing to
/// guess, so it is not locked with the passwords.
pub(crate) async fn log_in(state: &State, given: &Assertion<'_>, key: Option<&str>) -> Result<Tokens, Fault> {
    on(state)?;
    let client = webauthn::decode(given.client_data).ok_or(REFUSED)?;
    let signed = webauthn::challenge_of(&client).ok_or(REFUSED)?;
    take(state, &signed, Purpose::Login).await?.ok_or(REFUSED)?;
    let credential_id = webauthn::decode(given.credential_id).ok_or(REFUSED)?;
    let id = crypto::hex(&crypto::sha256(&credential_id));
    let row = state.store.passkey(&id).await?.ok_or(REFUSED)?;
    let stored = Credential {
        id: credential_id,
        algorithm: row.algorithm,
        public_key: crypto::unhex(&row.public_key).ok_or(REFUSED)?,
        counter: u32::try_from(row.counter).map_err(|_| REFUSED)?,
    };
    let data = webauthn::decode(given.authenticator_data).ok_or(REFUSED)?;
    let signature = webauthn::decode(given.signature).ok_or(REFUSED)?;
    let counter = webauthn::assertion(&client, &data, &signature, &signed, &site(state), &stored)
        .map(i64::from)
        .ok_or(REFUSED)?;
    // Of two logins with one counter value, one stores it. Many devices always
    // send 0: then only the time of the last use changes. A passkey that was
    // removed at this moment notes nothing and does not log in.
    if !state.store.use_passkey(&row.id, row.counter, counter, state.now()).await? {
        return Err(REFUSED);
    }
    let account = state.store.account(&row.user).await?.filter(|a| a.active()).ok_or(REFUSED)?;
    session::start(state, &account, key).await
}
