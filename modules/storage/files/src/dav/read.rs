//! `GET`, `HEAD` and `PROPFIND`.

use v2_sdk::Error;

use super::path::{PARTS, href};
use super::xml;
use super::{Answer, Body, Request};
use crate::caller::Caller;
use crate::headers::{self, Range};
use crate::settings::Config;
use crate::store::Files;

/// The most children that one PROPFIND shows.
const MOST_CHILDREN: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File(u64),
    Folder,
}

/// What is at `key`, or `None`.
pub(super) async fn kind(files: &impl Files, who: &Caller, key: &str) -> Result<Option<Kind>, Error> {
    if key.is_empty() {
        return Ok(Some(Kind::Folder));
    }
    if let Some(size) = files.size(&who.asker, key).await? {
        return Ok(Some(Kind::File(size)));
    }
    Ok((!files.list(&who.asker, key).await?.is_empty()).then_some(Kind::Folder))
}

fn missing() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such file or folder")
}

pub(super) async fn get(
    files: &impl Files,
    config: &Config,
    who: &Caller,
    request: &Request,
    key: &str,
) -> Result<Answer, Error> {
    let size = match kind(files, who, key).await?.ok_or_else(missing)? {
        Kind::File(size) => size,
        Kind::Folder => return Ok(Answer::not_allowed("a folder has no bytes to download")),
    };
    let mut answer = Answer::new(200).header("accept-ranges", "bytes");
    answer.headers.extend(headers::download(key));
    if request.method == "HEAD" {
        // The length of the GET answer; nothing is read.
        return Ok(answer.header("content-length", size.to_string()));
    }
    let span = match headers::range(request.range.as_deref(), size) {
        Range::Whole => None,
        Range::Part(start, end) => {
            answer.status = 206;
            answer = answer.header("content-range", format!("bytes {start}-{}/{size}", end - 1));
            Some((start, end))
        }
        Range::Outside => {
            return Ok(Answer::text(416, "the range starts after the end of the file")
                .header("content-range", format!("bytes */{size}")));
        }
    };
    answer.body = if size <= config.small {
        let data = files.get(&who.asker, key).await?;
        let (start, end) = span.unwrap_or((0, size));
        let part = data.get(start as usize..(end as usize).min(data.len())).unwrap_or_default();
        Body::Bytes(part.to_vec())
    } else {
        Body::Stream(key.to_owned(), span)
    };
    Ok(answer)
}

/// The direct files and folders below `key`, each once: `(path, size)`.
async fn children(files: &impl Files, who: &Caller, key: &str) -> Result<Vec<(String, Option<u64>)>, Error> {
    let mut found = std::collections::BTreeMap::new();
    for (path, size) in files.sizes(&who.asker, key).await? {
        let rest = if key.is_empty() { &*path } else { path.get(key.len() + 1..).unwrap_or_default() };
        let (name, size) = match rest.split_once('/') {
            Some((name, _)) => (name, None),
            None => (rest, Some(size)),
        };
        let child = if key.is_empty() { name.to_owned() } else { format!("{key}/{name}") };
        if child != PARTS {
            found.entry(child).or_insert(size);
        }
    }
    if found.len() > MOST_CHILDREN {
        return Err(Error::refused("E_TOO_LARGE", "the folder holds too many entries to show"));
    }
    Ok(found.into_iter().collect())
}

fn entry(config: &Config, key: &str, size: Option<u64>) -> String {
    let name = key.rsplit('/').next().unwrap_or(key);
    xml::response(&href(config.prefix(), key, size.is_none()), name, size)
}

pub(super) async fn propfind(
    files: &impl Files,
    config: &Config,
    who: &Caller,
    request: &Request,
    key: &str,
) -> Result<Answer, Error> {
    let depth = request.depth.as_deref().map_or("infinity", str::trim);
    if depth != "0" && depth != "1" {
        // RFC 4918 section 9.1: infinite depth is refused with this element.
        let body = format!("{}<D:error xmlns:D=\"DAV:\"><D:propfind-finite-depth/></D:error>", xml::HEAD);
        return Ok(Answer::xml(403, body));
    }
    let found = kind(files, who, key).await?.ok_or_else(missing)?;
    let mut responses = match found {
        Kind::File(size) => entry(config, key, Some(size)),
        Kind::Folder => entry(config, key, None),
    };
    if found == Kind::Folder && depth == "1" {
        for (child, size) in children(files, who, key).await? {
            responses.push_str(&entry(config, &child, size));
        }
    }
    Ok(Answer::xml(207, xml::multistatus(&responses)))
}
