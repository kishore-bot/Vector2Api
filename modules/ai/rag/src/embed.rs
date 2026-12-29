//! Vectors from the gateway (`ai.embed/1`), in batches that fit one call, with a
//! limit on how many calls go at once. Never inside a transaction.

use std::time::Duration;

use v2_sdk::{Error, Reply, Val};

use crate::core::{Asker, Core};
use crate::errors::{invalid, odd};
use crate::vector;

/// The most texts of one call of the gateway.
const MOST_TEXTS: usize = 128;
/// The quota of the gateway counts in windows of 60 seconds. A queued document
/// waits for a new one, at most this often for one batch.
const PATIENCE: u32 = 6;
const WAIT: Duration = Duration::from_secs(20);

/// The chunks as they go in one call: the gateway counts `32 + bytes + 16` for
/// each text against the `embedding_max_input` of the profile.
pub(crate) fn batches<'a, 'b>(texts: &'b [&'a str], most: usize) -> Vec<&'b [&'a str]> {
    let mut out = Vec::new();
    let (mut from, mut size) = (0, 32);
    for (at, text) in texts.iter().enumerate() {
        let cost = text.len() + 16;
        if at > from && (size + cost > most || at - from == MOST_TEXTS) {
            out.push(&texts[from..at]);
            (from, size) = (at, 32);
        }
        size += cost;
    }
    if from < texts.len() {
        out.push(&texts[from..]);
    }
    out
}

/// One call for one batch. `patient` waits when the quota is used up.
async fn ask(core: &Core, args: &Val, patient: bool) -> Result<Reply, Error> {
    let mut waited = 0;
    loop {
        let reply = {
            let _place = core.embedding.acquire().await.map_err(|_| invalid("the module is closing"))?;
            core.embed.ask(args.clone()).await
        };
        match reply {
            Err(error) if patient && error.code() == "E_RATE_LIMIT" && waited < PATIENCE => {
                waited += 1;
                tokio::time::sleep(WAIT).await;
            }
            other => return other,
        }
    }
}

/// One unit vector, as pgvector reads it, for each text.
pub(crate) async fn vectors(core: &Core, asker: &Asker, texts: &[&str], patient: bool) -> Result<Vec<String>, Error> {
    let mut out = Vec::with_capacity(texts.len());
    for batch in batches(texts, core.settings.embed_batch_bytes) {
        let args = Val::list([
            asker.cell.clone(),
            Val::from(core.settings.profile.as_str()),
            Val::list(batch.iter().map(|text| Val::from(*text))),
        ]);
        let reply = ask(core, &args, patient).await?;
        let Reply::Value(Val::List(items)) = reply else { return Err(odd("ai.embed/1")) };
        if items.len() != batch.len() {
            return Err(invalid("The embedder returned the wrong number of vectors."));
        }
        for item in items {
            let Val::Bytes(bytes) = item else { return Err(odd("ai.embed/1")) };
            out.push(vector::text(&bytes, core.settings.dimensions)?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::batches;

    #[test]
    fn every_batch_fits_and_nothing_is_lost() {
        let text = "x".repeat(100);
        let texts: Vec<&str> = vec![&text; 300];
        let made = batches(&texts, 1000);
        assert!(made.iter().all(|batch| 32 + batch.iter().map(|one| one.len() + 16).sum::<usize>() <= 1000));
        assert_eq!(made.iter().map(|batch| batch.len()).sum::<usize>(), 300);
        assert!(batches(&texts, 1 << 20).iter().all(|batch| batch.len() <= 128));
        assert!(batches(&[], 1000).is_empty());
    }
}
