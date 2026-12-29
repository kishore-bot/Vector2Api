//! A handler takes a complete upload: the parts become one file. It may be asked
//! again, and a crash in the middle is repaired by asking again.

use v2_sdk::Error;

use crate::caller::Caller;
use crate::layout::Found;
use crate::store::Files;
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
        return Ok(done);
    }
    assemble(files, who, &folder, &found, &done.path).await?;
    files.put(&who.asker, &format!("{folder}/done"), Vec::new()).await?;
    for (offset, length) in &found.parts {
        match files.delete(&who.asker, &format!("{folder}/p{offset}.{length}")).await {
            Err(error) if error.code() == "E_NOT_FOUND" => {}
            other => other?,
        }
    }
    Ok(done)
}
