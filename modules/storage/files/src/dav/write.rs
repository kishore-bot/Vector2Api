//! `PUT`, `DELETE`, `MKCOL`, `COPY` and `MOVE`, and the quota of a tenant.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use v2_sdk::Error;

use super::read::{Kind, kind};
use super::usage::Flight;
use super::{Answer, Dav, Request, case, path};
use crate::body::Body;
use crate::caller::Caller;
use crate::settings::Config;
use crate::store::{Files, Open};

/// Holds the lock of the tenant while its quota is checked and the file written.
/// It holds for one process, as in 1.0.0.
async fn writing<'a>(dav: &'a Dav, who: &Caller) -> tokio::sync::MutexGuard<'a, ()> {
    let mut hasher = DefaultHasher::new();
    who.tenant.hash(&mut hasher);
    dav.writing[(hasher.finish() % dav.writing.len() as u64) as usize].lock().await
}

/// Refuses a write that adds `adding` bytes and passes the quota: 507. What other
/// uploads write now counts too; `held` of it is this write's own.
async fn fits(
    files: &impl Files,
    config: &Config,
    dav: &Dav,
    who: &Caller,
    (adding, held): (u64, u64),
    now: u64,
) -> Result<Option<Answer>, Error> {
    if adding == 0 {
        return Ok(None);
    }
    let used = match dav.usage.get(&who.tenant, now) {
        Some(used) => used,
        None => {
            let listing = dav.usage.list(&who.tenant);
            let listed = files.used(&who.asker).await?;
            listing.counted(listed, now)
        }
    };
    let others = dav.flying.of(&who.tenant).saturating_sub(held);
    let over = used.saturating_add(adding).saturating_add(others) > config.quota;
    Ok(over.then(|| Answer::text(507, "this write would pass the quota. Delete files or ask for more space")))
}

/// The bytes written to storage at once. Small, so that also the slowest client
/// gives a write well within the minute after which storage drops an upload.
const CHUNK: usize = 256 << 10;

/// Writes the body into `upload` as it arrives, while it fits the quota. `Some`:
/// the answer that refuses it.
#[allow(clippy::too_many_arguments)] // The write, and what bounds it.
async fn receive(
    files: &impl Files,
    config: &Config,
    dav: &Dav,
    who: &Caller,
    body: &mut impl Body,
    upload: i64,
    old: u64,
    now: u64,
    flight: &mut Flight<'_>,
) -> Result<(u64, Option<Answer>), Error> {
    let mut held = Vec::new();
    let mut size = 0u64;
    let mut ended = false;
    while !ended {
        match body.next().await? {
            Some(piece) => {
                size += piece.len() as u64;
                if held.is_empty() {
                    held = piece;
                } else {
                    held.extend_from_slice(&piece);
                }
            }
            None => ended = true,
        }
        if held.len() >= CHUNK || ended && !held.is_empty() {
            let adding = size.saturating_sub(old);
            flight.holds(adding);
            if let Some(refused) = fits(files, config, dav, who, (adding, adding), now).await? {
                return Ok((size, Some(refused)));
            }
            files.write(&who.asker, upload, std::mem::take(&mut held)).await?;
        }
    }
    Ok((size, None))
}

/// Looked at again before the file is kept: while the client sent, a lock may
/// have come, or the file that this one replaces may have gone.
#[allow(clippy::too_many_arguments)] // The write, and what bounds it.
async fn still_allowed(
    files: &impl Files,
    config: &Config,
    dav: &Dav,
    who: &Caller,
    (key, if_header): (&str, Option<&str>),
    (size, old): (u64, Option<u64>),
    now: u64,
    flight: &mut Flight<'_>,
) -> Result<Option<Answer>, Error> {
    if dav.locks.blocks(who.name(), key, if_header, now, false) {
        return Ok(Some(Answer::text(423, "this resource was locked while it was sent")));
    }
    // A new file is counted in full already.
    let Some(old) = old else { return Ok(None) };
    let there = files.size(&who.asker, key).await?.unwrap_or(0);
    if there >= old {
        return Ok(None);
    }
    dav.usage.forget(&who.tenant);
    let adding = size.saturating_sub(there);
    flight.holds(adding);
    fits(files, config, dav, who, (adding, adding), now).await
}

#[allow(clippy::too_many_arguments)] // The request and what bounds it.
pub(super) async fn put(
    files: &impl Files,
    config: &Config,
    dav: &Dav,
    who: &Caller,
    body: &mut impl Body,
    (key, if_header): (&str, Option<&str>),
    now: u64,
) -> Result<Answer, Error> {
    if key.is_empty() {
        return Ok(Answer::not_allowed("the root folder is not a file"));
    }
    let old = match kind(files, who, key).await? {
        Some(Kind::Folder) => return Ok(Answer::text(409, "a folder has this name")),
        Some(Kind::File(size)) => Some(size),
        None => None,
    };
    let Some(_slot) = dav.sending.take(&who.tenant) else {
        return Ok(Answer::text(429, "too many files are sent at once. Try again"));
    };
    let open = Open::begin(files, &who.asker, key).await?;
    let upload = open.number();
    // No lock of the tenant is held while the client sends: each upload says what
    // it adds, so that uploads at the same moment do not each take the whole rest.
    // One process, as the lock of the tenant.
    let mut flight = dav.flying.begin(&who.tenant);
    let mut received = receive(files, config, dav, who, body, upload, old.unwrap_or(0), now, &mut flight).await;
    if let Ok((size, None)) = received {
        let late = still_allowed(files, config, dav, who, (key, if_header), (size, old), now, &mut flight).await;
        received = late.map(|refused| (size, refused));
    }
    let keep = matches!(received, Ok((_, None)));
    let ended = open.end(keep).await;
    let (size, refused) = received?;
    if let Some(refused) = refused {
        return Ok(refused);
    }
    ended?;
    dav.usage.add(&who.tenant, size.saturating_sub(old.unwrap_or(0)));
    Ok(Answer::new(if old.is_some() { 204 } else { 201 }))
}

/// The files of `key`, which is a file or a folder.
async fn files_of(files: &impl Files, who: &Caller, key: &str, found: Kind) -> Result<Vec<String>, Error> {
    match found {
        Kind::File(_) => Ok(vec![key.to_owned()]),
        Kind::Folder => files.list(&who.asker, key).await,
    }
}

async fn remove(files: &impl Files, who: &Caller, key: &str, found: Kind) -> Result<(), Error> {
    for path in files_of(files, who, key, found).await? {
        files.delete(&who.asker, &path).await?;
    }
    Ok(())
}

pub(super) async fn delete(files: &impl Files, who: &Caller, key: &str) -> Result<Answer, Error> {
    if key.is_empty() {
        return Ok(Answer::text(403, "the root folder cannot be deleted"));
    }
    match kind(files, who, key).await? {
        Some(found) => {
            remove(files, who, key, found).await?;
            Ok(Answer::new(204))
        }
        None => Ok(Answer::text(404, "there is no such file or folder")),
    }
}

/// A folder is virtual: it is there once a file is put into it. So this keeps
/// nothing and says 201, and clients that then upload into it work.
pub(super) async fn mkcol(files: &impl Files, who: &Caller, request: &Request, key: &str) -> Result<Answer, Error> {
    if !request.body.is_empty() {
        return Ok(Answer::text(415, "MKCOL with a body is not supported"));
    }
    if key.is_empty() || kind(files, who, key).await?.is_some() {
        return Ok(Answer::not_allowed("the folder already exists"));
    }
    Ok(Answer::new(201))
}

/// Why a source may not go onto a destination. A destination inside the source,
/// or a folder that holds it, would destroy the source.
fn refused_pair(key: &str, to: &str) -> Option<&'static str> {
    // In any case of the letters: on some disks that is the same folder.
    let below = |child: &str, parent: &str| {
        case::folded(child).strip_prefix(&case::folded(parent)).is_some_and(|rest| rest.starts_with('/'))
    };
    if key.is_empty() {
        Some("the root folder cannot be copied or moved")
    } else if to.is_empty() || to == key {
        Some("the destination is the root or the same as the source")
    } else if below(to, key) || below(key, to) {
        Some("a folder cannot be copied or moved into itself or onto a folder that holds it")
    } else {
        None
    }
}

/// The files of `key`, which is a file or a folder, with their sizes.
async fn sized(files: &impl Files, who: &Caller, key: &str, found: Kind) -> Result<Vec<(String, u64)>, Error> {
    match found {
        Kind::File(size) => Ok(vec![(key.to_owned(), size)]),
        Kind::Folder => files.sizes(&who.asker, key).await,
    }
}

fn total(files: &[(String, u64)]) -> u64 {
    files.iter().fold(0, |sum, (_, size)| sum.saturating_add(*size))
}

pub(super) async fn copy_or_move(
    files: &impl Files,
    config: &Config,
    dav: &Dav,
    who: &Caller,
    request: &Request,
    key: &str,
    now: u64,
) -> Result<Answer, Error> {
    let Some(target) = request.destination.as_deref() else {
        return Ok(Answer::text(400, "COPY and MOVE need a Destination header"));
    };
    let to = path::key_of(config.prefix(), target, request.host.as_deref())?;
    if let Some(why) = refused_pair(key, &to) {
        return Ok(Answer::text(403, why));
    }
    let overwrite = match request.overwrite.as_deref().map(str::trim) {
        None | Some("T" | "t") => true,
        Some("F" | "f") => false,
        Some(_) => return Ok(Answer::text(400, "Overwrite must be T or F")),
    };
    let _guard = writing(dav, who).await;
    let Some(source) = kind(files, who, key).await? else {
        return Ok(Answer::text(404, "there is no such file or folder"));
    };
    if case::only_case(key, &to) && !case::exact(files, who, &to).await? {
        if request.method == "MOVE" {
            let sources = sized(files, who, key, source).await?;
            if let Some(refused) = fits(files, config, dav, who, (total(&sources), 0), now).await? {
                return Ok(refused);
            }
            let moved = case::rename(files, who, key, &to, &sources).await;
            dav.usage.forget(&who.tenant);
            return moved;
        }
        // The source itself answers for the destination.
        if kind(files, who, &to).await?.is_some() {
            return Ok(Answer::text(403, "the disk does not tell these two names apart"));
        }
    }
    let old = kind(files, who, &to).await?;
    if old.is_some() && !overwrite {
        return Ok(Answer::text(412, "the destination exists and Overwrite is F"));
    }
    // A file cannot replace a folder, or the other way round, without removing
    // it first, and then a failed copy would leave neither.
    let is_folder = |found: Kind| found == Kind::Folder;
    if old.is_some_and(|old| is_folder(old) != is_folder(source)) {
        return Ok(Answer::text(409, "the destination is of another kind. Delete it first"));
    }
    let sources = sized(files, who, key, source).await?;
    let replaced = match old {
        Some(found) => sized(files, who, &to, found).await?,
        None => Vec::new(),
    };
    // Checked as a copy also for a move: both are there for a moment.
    let adding = total(&sources).saturating_sub(total(&replaced));
    // Said before the check, so that an upload that runs meanwhile counts it too.
    let mut flight = dav.flying.begin(&who.tenant);
    flight.holds(adding);
    if let Some(refused) = fits(files, config, dav, who, (adding, adding), now).await? {
        return Ok(refused);
    }
    // Copy first: a file is replaced as a whole. Then remove what the source
    // does not have, so a copy that fails leaves the old files.
    let mut copied = HashSet::with_capacity(sources.len());
    for (path, _) in &sources {
        let new = format!("{to}{}", &path[key.len()..]);
        files.copy(&who.asker, path, &new).await?;
        copied.insert(new);
    }
    for (path, _) in replaced.iter().filter(|(path, _)| !copied.contains(path)) {
        files.delete(&who.asker, path).await?;
    }
    if request.method == "MOVE" {
        for (path, _) in &sources {
            files.delete(&who.asker, path).await?;
        }
    }
    dav.usage.forget(&who.tenant);
    Ok(Answer::new(if old.is_some() { 204 } else { 201 }))
}
