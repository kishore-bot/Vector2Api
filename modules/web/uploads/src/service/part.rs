//! `HEAD`: how far an upload is. `PATCH`: its next bytes, stored in segments as
//! they arrive, so a cut loses at most the last segment that was not full.

use v2_sdk::Error;

use crate::body::Body;
use crate::caller::Caller;
use crate::date;
use crate::flying::Flight;
use crate::layout::{Found, MOST_PARTS};
use crate::store::Files;
use crate::tus::{self, Answer, Asked};
use crate::writers::Writer;

/// The bytes of one part in storage. With `MOST_PARTS` it holds 8 GiB.
pub(crate) const SEGMENT: usize = 8 << 20;

pub(super) async fn head(
    files: &impl Files,
    who: &Caller,
    id: &str,
    found: &Found,
    expires: u64,
    length: u64,
) -> Result<Answer, Error> {
    let answer = Answer::new(200)
        .header("upload-offset", found.offset())
        .header("upload-length", length)
        .header("upload-expires", date::http(expires));
    let info = format!("{}/{id}/i{expires}.{length}", who.folder);
    let metadata = String::from_utf8(files.get(&who.asker, &info).await?).unwrap_or_default();
    // It was a header of the client; a broken one is not sent back.
    let printable = !metadata.is_empty() && metadata.bytes().all(|b| (0x20..0x7f).contains(&b));
    Ok(if printable { answer.header("upload-metadata", metadata) } else { answer })
}

/// The parts of one upload as they are written.
struct Writing<'a, F> {
    files: &'a F,
    who: &'a Caller,
    folder: &'a str,
    /// The bytes that are stored.
    at: u64,
    parts: usize,
    writer: &'a Writer,
    /// The info file, which the quota did not count at the start.
    info: String,
}

/// Whether the bytes that fly now fit the quota of `[files]` beside what is stored. At the
/// start every user of a tenant is told the same room, so it is asked again for each part.
async fn fits(files: &impl Files, who: &Caller, info: &str, flying: u64) -> Result<bool, Error> {
    let Some(quota) = files.quota().await? else { return Ok(true) };
    let noted = files.size(&who.asker, info).await?.unwrap_or(0);
    Ok(files.used(&who.asker).await?.saturating_sub(noted).saturating_add(flying) <= quota)
}

impl<F: Files> Writing<'_, F> {
    /// Stores `data` as the next part. `Some`: why it was not stored.
    async fn store(&mut self, data: Vec<u8>) -> Result<Option<Answer>, Error> {
        if data.is_empty() {
            return Ok(None);
        }
        if self.parts >= MOST_PARTS {
            return Ok(Some(Answer::refuse(413, "too many parts. Send bigger ones")));
        }
        let Some(_storing) = self.writer.store().await else {
            return Ok(Some(Answer::refuse(409, "a newer request writes this upload. Ask with HEAD where it stands")));
        };
        let size = data.len() as u64;
        let (_flight, flying) = Flight::begin(self.files, &self.who.tenant, size);
        if !fits(self.files, self.who, &self.info, flying).await? {
            return Ok(Some(super::create::no_room()));
        }
        let path = format!("{}/p{}.{size}", self.folder, self.at);
        self.files.put(&self.who.asker, &path, data).await?;
        self.at += size;
        self.parts += 1;
        Ok(None)
    }
}

#[allow(clippy::too_many_arguments)] // The request, the upload and where it stands.
pub(super) async fn patch(
    files: &impl Files,
    who: &Caller,
    found: &Found,
    asked: Asked,
    body: &mut impl Body,
    writer: &Writer,
    (expires, length): (u64, u64),
) -> Result<Answer, Error> {
    if asked.content_type.as_deref() != Some(tus::PART_TYPE) {
        return Ok(Answer::refuse(415, "send Content-Type: application/offset+octet-stream"));
    }
    let offset = found.offset();
    if tus::number(asked.offset.as_deref()) != Some(offset) {
        return Ok(Answer::refuse(409, "Upload-Offset is not where the upload stands. Ask with HEAD")
            .header("upload-offset", offset));
    }
    let folder = found.files.first().and_then(|path| path.rsplit_once('/')).map(|(folder, _)| folder);
    let folder = folder.ok_or_else(|| Error::failed("storage", "an upload has no folder"))?;
    let info = format!("{folder}/i{expires}.{length}");
    let mut writing = Writing { files, who, folder, at: offset, parts: found.parts.len(), writer, info };
    let mut held = Vec::new();
    loop {
        let piece = match body.next().await {
            Ok(Some(piece)) => piece,
            Ok(None) => break,
            // The client left or was too slow: what arrived is kept for the next try.
            Err(error) => {
                writing.store(held).await?;
                return Err(error);
            }
        };
        if writing.at + (held.len() + piece.len()) as u64 > length {
            return Ok(Answer::refuse(413, "the part goes past Upload-Length"));
        }
        if held.is_empty() {
            held = piece;
        } else {
            held.extend_from_slice(&piece);
        }
        if held.len() >= SEGMENT
            && let Some(refused) = writing.store(std::mem::take(&mut held)).await?
        {
            return Ok(refused);
        }
    }
    if let Some(refused) = writing.store(held).await? {
        return Ok(refused);
    }
    Ok(Answer::new(204).header("upload-offset", writing.at).header("upload-expires", date::http(expires)))
}
