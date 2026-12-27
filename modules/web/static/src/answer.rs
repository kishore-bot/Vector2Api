//! What is answered for a file: which file is sent (a packed one or the file
//! itself), its mark, its headers, and whether its bytes go from memory or as a flow.

use std::os::unix::fs::FileExt;
use std::sync::Arc;

use crate::cache::Cache;
use crate::encoding;
use crate::open::{self, Opened, Stamp};
use crate::range::{self, Range};
use crate::settings::{Config, Mount};
use crate::types;

/// What the request says that matters for a file.
#[derive(Debug, Default)]
pub(crate) struct Asked {
    pub head: bool,
    pub if_none_match: Option<String>,
    pub if_range: Option<String>,
    pub range: Option<String>,
    pub accept_encoding: Option<String>,
}

pub(crate) enum Body {
    None,
    Bytes(Vec<u8>),
    /// A part of an open file: the first byte and the number of bytes.
    Flow(std::fs::File, u64, u64),
}

pub(crate) struct Answer {
    pub status: i64,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

/// The file to send, and its coding when it is a packed one. A packed file that
/// is older than the file is left out: it is of an earlier version.
fn chosen(mount: &Mount, name: &str, asked: &Asked, plain: Opened) -> (Opened, String, Option<&'static str>) {
    // A range counts in the bytes of the file itself.
    if asked.range.is_none() {
        for (coding, end) in encoding::taken(asked.accept_encoding.as_deref()) {
            let packed = format!("{name}{end}");
            if let Some(found) = open::file(&mount.dir, &packed)
                && found.stamp.modified >= plain.stamp.modified
            {
                return (found, packed, Some(coding));
            }
        }
    }
    (plain, name.to_owned(), None)
}

fn mark(stamp: Stamp, coding: Option<&str>) -> String {
    let (seconds, nanos) = stamp.modified;
    let coding = coding.map_or(String::new(), |coding| format!("-{coding}"));
    format!("\"{seconds:x}.{nanos:x}-{:x}{coding}\"", stamp.size)
}

/// `If-None-Match`: a list of marks or `*`. The weak mark does not matter here.
fn matches(header: Option<&str>, etag: &str) -> bool {
    header.is_some_and(|header| {
        header.split(',').map(str::trim).any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
    })
}

/// The answer for the file `name` of `mount`. `None`: there is no such file.
/// It reads the disk, so it runs on the blocking pool.
pub(crate) fn of(config: &Config, cache: &Cache, mount: &Mount, name: &str, asked: &Asked) -> Option<Answer> {
    let plain = open::file(&mount.dir, name)?;
    let (found, sent, coding) = chosen(mount, name, asked, plain);
    let etag = mark(found.stamp, coding);
    let caching = if types::hashed(name) { "public, max-age=31536000, immutable" } else { "no-cache" };
    let mut headers = vec![
        ("etag", etag.clone()),
        ("cache-control", caching.to_owned()),
        ("accept-ranges", "bytes".to_owned()),
        ("x-content-type-options", "nosniff".to_owned()),
        ("vary", "accept-encoding".to_owned()),
    ];
    if let Some(coding) = coding {
        headers.push(("content-encoding", coding.to_owned()));
    }
    if matches(asked.if_none_match.as_deref(), &etag) {
        return Some(Answer { status: 304, headers, body: Body::None });
    }
    headers.push(("content-type", types::of(name).to_owned()));
    let size = found.stamp.size;
    // `If-Range` with another mark means the client has parts of an older file.
    let current = asked.if_range.as_deref().is_none_or(|tag| tag == etag);
    if asked.head {
        // The length of the GET answer; no byte is read and no flow is opened.
        headers.push(("content-length", size.to_string()));
        return Some(Answer { status: 200, headers, body: Body::None });
    }
    let wanted = if current { range::of(asked.range.as_deref(), size) } else { Range::Whole };
    let (status, start, length) = match wanted {
        Range::Whole => (200, 0, size),
        Range::Part(start, length) => {
            headers.push(("content-range", format!("bytes {start}-{}/{size}", start + length - 1)));
            (206, start, length)
        }
        Range::Outside => {
            headers.push(("content-range", format!("bytes */{size}")));
            return Some(Answer { status: 416, headers, body: Body::None });
        }
    };
    let body = if size <= config.small {
        let bytes = whole(cache, mount.dir.join(&sent), &found)?;
        let from = usize::try_from(start).ok()?;
        let to = from.checked_add(usize::try_from(length).ok()?)?;
        Body::Bytes(bytes.get(from..to)?.to_vec())
    } else {
        Body::Flow(found.file, start, length)
    };
    Some(Answer { status, headers, body })
}

/// The whole of a small file, from memory when it has not changed.
fn whole(cache: &Cache, path: std::path::PathBuf, found: &Opened) -> Option<Arc<[u8]>> {
    if let Some(kept) = cache.get(&path, found.stamp) {
        return Some(kept);
    }
    let mut bytes = vec![0; usize::try_from(found.stamp.size).ok()?];
    // A file that got shorter since it was opened is not served half.
    found.file.read_exact_at(&mut bytes, 0).ok()?;
    let bytes: Arc<[u8]> = bytes.into();
    cache.put(path, found.stamp, bytes.clone());
    Some(bytes)
}
