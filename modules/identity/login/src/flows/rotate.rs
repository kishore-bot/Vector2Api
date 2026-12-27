//! The change of the signing key without a stop: a row in the database that every
//! worker reads. The new key is published first and signs later, so that no
//! reader meets a key that it does not know.

use std::sync::Arc;

use zeroize::Zeroizing;

use crate::rules::access;
use crate::rules::ring::{self, Change, Key};
use crate::state::State;
use crate::store::SigningKey;
use crate::web::MAX_AGE;

/// The least time between the publishing and the signing: two reads of a worker.
pub(crate) const LEAST_LEAD: i64 = 2 * crate::keys::RENEW.as_secs() as i64;
/// What `rotate-key` takes without `--in`: longer than a reader keeps the public
/// keys, and the reads of the workers on top.
pub(crate) const LEAD: i64 = MAX_AGE as i64 + 3 * LEAST_LEAD;

const NO_DATA: &str = "the signing keys in the database are sealed with login.data, which is not set: \
                       `vector2 secrets set login.data`. Make one with `openssl rand -base64 32`";

/// What the seal is bound to: a row cannot be changed without the key.
fn bound(generation: i64, starts: i64, alone: bool) -> String {
    format!("signing-key:{generation}:{starts}:{alone}")
}

/// The rows, opened, by generation. `Err` says what to change; nothing is left out.
async fn changes(state: &State) -> Result<Vec<Change>, String> {
    let mut rows = state.store.signing_keys().await.map_err(|error| format!("{error:?}"))?;
    rows.sort_by_key(|row| row.generation);
    let open = |row: &SigningKey| {
        let sealer = state.sealer.as_ref().ok_or(NO_DATA)?;
        let belongs = bound(row.generation, row.starts, row.alone);
        let key = sealer.open(&row.sealed, &belongs).and_then(|pkcs8| Key::from_pkcs8(&pkcs8));
        let key = key.ok_or("a signing key in the database cannot be opened. Is login.data the right one?")?;
        Ok(Change { generation: row.generation, starts: row.starts, alone: row.alone, key: Arc::new(key) })
    };
    rows.iter().map(|row| open(row).map_err(|why: &str| why.to_owned())).collect()
}

/// Reads the changes into the signer. After a fault the signer keeps what it had.
pub(crate) async fn read(state: &State) -> Result<(), String> {
    let changes = changes(state).await?;
    state.signer.rotated(&changes);
    Ok(())
}

/// Adds a key that signs `lead` seconds from now. `alone`: at once, and the keys
/// before it stop counting. Gives the time from which it signs.
pub(crate) async fn rotate(state: &State, lead: i64, alone: bool) -> Result<i64, String> {
    let sealer = state.sealer.as_ref().ok_or(NO_DATA)?;
    let before = changes(state).await?;
    let now = state.now();
    if !alone && let Some(waiting) = before.iter().find(|change| change.starts > now) {
        return Err(format!(
            "a new key is waiting already: it signs in {} seconds. Run this again after that, or with --now",
            waiting.starts - now
        ));
    }
    let generation = before.last().map_or(1, |change| change.generation + 1);
    let starts = if alone { now } else { now + lead };
    let secret = access::new_key().map_err(|_| "no random numbers".to_owned())?;
    let pkcs8 = Zeroizing::new(access::decode(secret.expose()).ok_or("the new key cannot be read")?);
    let sealed = sealer
        .seal(&pkcs8, &bound(generation, starts, alone))
        .map_err(|_| "the new key could not be sealed".to_owned())?;
    let row = SigningKey { generation, starts, alone, sealed };
    // The generation is the key of the row: of two commands at once, one is refused.
    if !state.store.add_signing_key(&row).await.map_err(|error| format!("{error:?}"))? {
        return Err("another rotate-key ran at the same moment. Nothing was changed".into());
    }
    // Keys that no token needs any more leave the database. The newest stays.
    for old in &before {
        if ring::until(&before, old.generation, state.config.access) <= now {
            state.store.remove_signing_key(old.generation).await.map_err(|error| format!("{error:?}"))?;
        }
    }
    read(state).await?;
    Ok(starts)
}
