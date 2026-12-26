//! An incoming call: signature over the raw bytes first, then the message is
//! taken once and becomes a job of the app.

use v2_db_use::Time;
use v2_sdk::Error;

use crate::repo::{Repo, Sender};
use crate::seal::Sealer;
use crate::sign;

/// The longest `webhook-id` that is stored.
const MOST_ID: usize = 200;
/// Stands for the key of an unknown sender, so that it costs the same work.
const NO_KEY: [u8; 32] = [0; 32];

pub(crate) struct Call<'a> {
    pub(crate) sender: &'a str,
    pub(crate) id: Option<&'a str>,
    pub(crate) timestamp: Option<&'a str>,
    pub(crate) signature: Option<&'a str>,
    pub(crate) body: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Stored now or before.
    Taken,
    /// One answer for every reason, so that none can be found out.
    Refused,
    /// Signed well, but the body is not text.
    NotText,
}

pub(crate) fn belongs(tenant: &str, id: &str) -> String {
    format!("sender\n{tenant}\n{id}")
}

fn is_id(text: &str) -> bool {
    text.len() == 36 && text.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn keys(sealer: &Sealer, sender: &Sender, now: Time) -> Result<Vec<Vec<u8>>, Error> {
    let bound = belongs(&sender.tenant, &sender.id);
    let mut keys = vec![sealer.open(&sender.secret, &bound)?];
    if let Some(old) = &sender.old_secret
        && sender.old_until.is_some_and(|until| until > now)
    {
        keys.push(sealer.open(old, &bound)?);
    }
    Ok(keys)
}

pub(crate) async fn receive(repo: &impl Repo, sealer: &Sealer, call: Call<'_>, now: Time) -> Result<Answer, Error> {
    let (Some(id), Some(timestamp), Some(signature)) = (call.id, call.timestamp, call.signature) else {
        return Ok(Answer::Refused);
    };
    if id.is_empty() || id.len() > MOST_ID || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return Ok(Answer::Refused);
    }
    // A text of another form is no id, and the database is not asked for it.
    let found = if is_id(call.sender) { repo.sender(call.sender).await? } else { None };
    let known = match &found {
        Some(sender) => keys(sealer, sender, now)?,
        None => vec![NO_KEY.to_vec()],
    };
    let good = sign::verify(&known, id, timestamp, signature, call.body, now.0 / 1_000_000);
    let Some(sender) = found.filter(|_| good) else { return Ok(Answer::Refused) };
    let Some(body) = std::str::from_utf8(call.body).ok().filter(|text| !text.contains('\0')) else {
        return Ok(Answer::NotText);
    };
    repo.take_once(&sender, id, body).await?;
    Ok(Answer::Taken)
}
