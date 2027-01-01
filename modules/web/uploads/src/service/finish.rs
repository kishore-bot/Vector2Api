//! A handler takes a complete upload: the parts become one file. It may be asked
//! again, and a crash in the middle is repaired by asking again.

use v2_sdk::Error;

use crate::caller::Caller;
use crate::layout::Found;
use crate::store::Files;
use crate::sweep::gone_is_fine;
use crate::tus;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Finished {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub size: u64,
}

fn missing() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such upload")
}

async fn assemble(files: &impl Files, who: &Caller, folder: &str, found: &Found, to: &str) -> Result<(), Error> {
    let upload = files.begin(&who.asker, to).await?;
    let written = async {
        // One part in memory at a time.
        for (offset, length) in found.chain() {
            let part = files.get(&who.asker, &format!("{folder}/p{offset}.{length}")).await?;
            if part.len() as u64 != length {
                return Err(Error::failed("storage", "a part of an upload is not whole"));
            }
            files.write(&who.asker, upload, part).await?;
        }
        Ok(())
    }
    .await;
    match written {
        Ok(()) => files.end(&who.asker, upload, true).await,
        Err(error) => {
            // The first error is the one to tell.
            let _ = files.end(&who.asker, upload, false).await;
            Err(error)
        }
    }
}

pub(crate) async fn finish(files: &impl Files, who: &Caller, id: &str, now: u64) -> Result<Finished, Error> {
    let found = super::load(files, who, id).await?.ok_or_else(missing)?;
    let (expires, length) = found.info.unwrap_or_default();
    if expires <= now && !found.done {
        return Err(missing());
    }
    if found.offset() < length {
        return Err(Error::refused("E_CONFLICT", "the upload is not complete"));
    }
    let folder = format!("{}/{id}", who.folder);
    let info = format!("{folder}/i{expires}.{length}");
    let metadata = String::from_utf8(files.get(&who.asker, &info).await?).unwrap_or_default();
    let (name, kind) = tus::metadata(&metadata);
    let path = format!("uploads/{id}{}", tus::ending(&name));
    let done = Finished { path, name, kind, size: length };
    if found.done {
        // The app may have removed the file since.
        files.size(&who.asker, &done.path).await?.ok_or_else(missing)?;
        // A delete that was cut before left parts behind. The file is there also
        // when they cannot go now: they go when the upload is old.
        let _ = remove_parts(files, who, &found).await;
        return Ok(done);
    }
    assemble(files, who, &folder, &found, &done.path).await?;
    files.put(&who.asker, &format!("{folder}/done"), Vec::new()).await?;
    remove_parts(files, who, &found).await?;
    Ok(done)
}

/// Every part, also a shorter one of an offset that a longer one covers.
async fn remove_parts(files: &impl Files, who: &Caller, found: &Found) -> Result<(), Error> {
    for path in &found.files {
        if !path.rsplit('/').next().is_some_and(|name| name.starts_with('p')) {
            continue;
        }
        gone_is_fine(files.delete(&who.asker, path).await)?;
    }
    Ok(())
}
