//! `HEAD`: how far an upload is. `PATCH`: its next bytes, stored in segments as
//! they arrive, so a cut loses at most the last segment that was not full.

use v2_sdk::Error;

use crate::body::Body;
use crate::caller::Caller;
use crate::date;
use crate::layout::{Found, MOST_PARTS};
use crate::store::Files;
use crate::tus::{self, Answer, Asked};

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
}

impl<F: Files> Writing<'_, F> {
    /// Stores `data` as the next part. `false`: the upload has too many parts.
    async fn store(&mut self, data: Vec<u8>) -> Result<bool, Error> {
        if data.is_empty() {
            return Ok(true);
        }
        if self.parts >= MOST_PARTS {
            return Ok(false);
        }
        let size = data.len() as u64;
        let path = format!("{}/p{}.{size}", self.folder, self.at);
        self.files.put(&self.who.asker, &path, data).await?;
        self.at += size;
        self.parts += 1;
        Ok(true)
    }
}

fn too_many() -> Answer {
    Answer::refuse(413, "too many parts. Send bigger ones")
}

#[allow(clippy::too_many_arguments)] // The request, the upload and where it stands.
pub(super) async fn patch(
    files: &impl Files,
    who: &Caller,
    found: &Found,
    asked: Asked,
    body: &mut impl Body,
    expires: u64,
    length: u64,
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
    let mut writing = Writing { files, who, folder, at: offset, parts: found.parts.len() };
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
        if held.len() >= SEGMENT && !writing.store(std::mem::take(&mut held)).await? {
            return Ok(too_many());
        }
    }
    if !writing.store(held).await? {
        return Ok(too_many());
    }
    Ok(Answer::new(204).header("upload-offset", writing.at).header("upload-expires", date::http(expires)))
}
