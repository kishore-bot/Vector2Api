//! `POST`: a new upload. The clean-up of this user's old uploads happens here,
//! because storage is only reached with the caller of a request.

use v2_sdk::Error;

use crate::body::Body;
use crate::caller::Caller;
use crate::date;
use crate::layout;
use crate::settings::Config;
use crate::store::Files;
use crate::tus::{self, Answer, Asked};

fn new_id() -> Result<String, Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::failed("random", "the system gave no random bytes"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The finished uploads of one user that are still known, so that `finished` may
/// be asked again. Each keeps two files until it expires, and storage lists
/// 10,000 at most.
const MOST_FINISHED: usize = 1000;
/// The most that one look forgets (a start looks twice), so that a request does
/// not run into its deadline.
/// Each start adds one at most, so the number still comes down.
const FORGOTTEN_AT_ONCE: usize = 20;

/// The open uploads of the caller.
struct Open {
    count: usize,
    /// Bytes that they still have to send.
    waiting: u64,
}

/// Removes the uploads of the caller that are too old, and the oldest finished
/// ones past [`MOST_FINISHED`]. Counts the open ones.
async fn open_uploads(files: &impl Files, who: &Caller, now: u64) -> Result<Open, Error> {
    let listed = files.list(&who.asker, &who.folder).await?;
    let mut open = Open { count: 0, waiting: 0 };
    let mut finished = Vec::new();
    for found in layout::uploads(&who.folder, &listed).into_values() {
        match found.info {
            Some((expires, _)) if expires > now && found.done => finished.push((expires, found)),
            Some((expires, length)) if expires > now => {
                open.count += 1;
                open.waiting = open.waiting.saturating_add(length.saturating_sub(found.offset()));
            }
            _ => super::remove(files, who, &found).await?,
        }
    }
    let past = finished.len().saturating_sub(MOST_FINISHED);
    if past > 0 {
        finished.sort_unstable_by_key(|(expires, _)| *expires);
        for (_, found) in finished.iter().take(past.min(FORGOTTEN_AT_ONCE)) {
            // The info file first here: what is left when this is cut short is
            // no upload, not an open one, and the next start removes it.
            for path in found.files.iter().filter(|path| path.rsplit('/').next().is_some_and(|name| name.starts_with('i'))) {
                crate::sweep::gone_is_fine(files.delete(&who.asker, path).await)?;
            }
            super::remove(files, who, found).await?;
        }
    }
    Ok(open)
}

/// Whether `length` more bytes, with what the open uploads still have to send,
/// pass the quota of `[files]`. `noted` of what is stored is this upload's own.
async fn over_quota(files: &impl Files, who: &Caller, waiting: u64, length: u64, noted: u64) -> Result<bool, Error> {
    let Some(quota) = files.quota().await? else { return Ok(false) };
    let used = files.used(&who.asker).await?.saturating_sub(noted);
    Ok(used.saturating_add(waiting).saturating_add(length) > quota)
}

pub(super) fn no_room() -> Answer {
    Answer::refuse(507, "this file would pass the quota. Delete files or ask for more space")
}

fn too_many() -> Answer {
    Answer::refuse(429, "too many uploads are open. Finish or delete one")
}

pub(super) async fn create(
    files: &impl Files,
    config: &Config,
    who: &Caller,
    asked: Asked,
    body: &mut impl Body,
    now: u64,
) -> Result<Answer, Error> {
    if asked.deferred {
        return Ok(Answer::refuse(400, "send Upload-Length: a length that comes later is not taken"));
    }
    let Some(length) = tus::number(asked.length.as_deref()) else {
        return Ok(Answer::refuse(400, "send Upload-Length as a whole number of bytes"));
    };
    if length > config.max_size {
        return Ok(Answer::refuse(413, "the file is bigger than the server takes").header("tus-max-size", config.max_size));
    }
    if body.next().await?.is_some_and(|piece| !piece.is_empty()) {
        return Ok(Answer::refuse(400, "send no body here. Send the bytes with PATCH"));
    }
    let metadata = asked.metadata.unwrap_or_default();
    if metadata.len() > tus::MOST_METADATA {
        return Ok(Answer::refuse(413, "Upload-Metadata is too long"));
    }
    let open = open_uploads(files, who, now).await?;
    if open.count >= config.max_open {
        return Ok(too_many());
    }
    if over_quota(files, who, open.waiting, length, 0).await? {
        return Ok(no_room());
    }
    let id = new_id()?;
    let expires = now.saturating_add(config.seconds);
    // Written down first: a crash leaves a note without an upload, which the
    // hourly run removes.
    crate::sweep::note(files, who, &id, expires).await?;
    let info = format!("{}/{id}/i{expires}.{length}", who.folder);
    let noted = metadata.len() as u64;
    files.put(&who.asker, &info, metadata.into_bytes()).await?;
    // Counted again with this one written: of requests at the same moment, the
    // last one to write sees all the others, so neither limit is ever passed.
    let open = open_uploads(files, who, now).await?;
    let refused = if open.count > config.max_open {
        Some(too_many())
    } else if over_quota(files, who, open.waiting, 0, noted).await? {
        Some(no_room())
    } else {
        None
    };
    if let Some(refused) = refused {
        files.delete(&who.asker, &info).await?;
        crate::sweep::forget(files, expires, &id).await;
        return Ok(refused);
    }
    Ok(Answer::new(201)
        .header("location", format!("{}?id={id}", config.path))
        .header("upload-expires", date::http(expires)))
}
