//! A `File` answer. The handler only names it; the network side opens it, reads
//! the headers of the request (`Range`, `If-Range`, `If-None-Match`, HEAD) and
//! sends it in pieces, so it is never in Python and never whole in memory.

use std::fs::File;
use std::future::Future;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_NONE_MATCH, IF_RANGE,
    RANGE, X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderValue, Method, StatusCode};
use pyo3::exceptions::PyValueError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use tokio::task::{JoinHandle, spawn_blocking};
use v2_core::{Broken, Error, Parts, Response};
use v2_runtime::RawRequest;

use super::{Rules, open};

/// A file up to this size is read whole.
const SMALL: u64 = 256 * 1024;
const PIECE: u64 = 64 * 1024;
/// The longest name that a client is asked to save.
const MOST_NAME: usize = 200;

enum Source {
    Disk { folder: PathBuf, path: String },
    Data(Bytes),
}

pub(crate) struct FileOut {
    source: Source,
    shown: Shown,
}

/// The name a client saves a file as, and whether it may show it.
pub(super) struct Shown {
    name: String,
    inline: bool,
}

impl Shown {
    /// `name` may be a path: only its last part counts.
    pub(super) fn new(name: &str, inline: bool) -> Self {
        Self { name: plain_name(name), inline }
    }
}

/// What the request and the file give: an answer that is whole (304, 416), or
/// its headers with the part of the file that is its body.
pub(super) enum Head {
    Done(Response),
    Body(Response, u64, u64),
}

/// The status and headers for a file of `size` bytes whose version is `tag`.
pub(super) fn head(ask: &FileAsk, shown: &Shown, size: u64, tag: Option<String>) -> Head {
    let tag_value = tag.as_deref().and_then(|tag| HeaderValue::from_str(tag).ok());
    if let (Some(wanted), Some(tag), Some(value)) = (&ask.if_none_match, &tag, &tag_value)
        && matches_tag(wanted, tag)
    {
        return Head::Done(Response::empty(StatusCode::NOT_MODIFIED).header(ETAG, value.clone()));
    }
    // A range of another version of the file would be mixed with what the client has.
    let same = ask.if_range.as_deref().is_none_or(|wanted| Some(wanted) == tag.as_deref());
    let wanted = ask.range.as_deref().filter(|_| same).map_or(Wanted::All, |range| range_of(range, size));
    let (status, start, length) = match wanted {
        Wanted::All => (StatusCode::OK, 0, size),
        Wanted::Part(start, end) => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        Wanted::Outside => {
            let all = format!("bytes */{size}");
            let all = HeaderValue::from_str(&all).unwrap_or(HeaderValue::from_static("bytes */0"));
            return Head::Done(Response::empty(StatusCode::RANGE_NOT_SATISFIABLE).header(CONTENT_RANGE, all));
        }
    };
    let media = media_of(&shown.name);
    let inline = shown.inline && may_show(media);
    let mut response = Response::empty(status)
        .header(CONTENT_TYPE, HeaderValue::from_static(media))
        .header(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"))
        .header(CONTENT_DISPOSITION, disposition(&shown.name, inline))
        .header(ACCEPT_RANGES, HeaderValue::from_static("bytes"))
        .header(CONTENT_LENGTH, HeaderValue::from(length));
    if let Some(value) = tag_value {
        response = response.header(ETAG, value);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        let part = format!("bytes {start}-{}/{size}", start + length - 1);
        if let Ok(part) = HeaderValue::from_str(&part) {
            response = response.header(CONTENT_RANGE, part);
        }
    }
    Head::Body(response, start, length)
}

/// What the request says about a file.
#[derive(Default)]
pub(crate) struct FileAsk {
    head: bool,
    range: Option<Box<str>>,
    if_range: Option<Box<str>>,
    if_none_match: Option<Box<str>>,
}

impl FileAsk {
    pub(super) fn is_head(&self) -> bool {
        self.head
    }

    pub(crate) fn of(request: &RawRequest) -> Option<Box<Self>> {
        let text = |name| request.headers.get(name).and_then(|value| value.to_str().ok()).map(Box::from);
        let ask = Self {
            head: request.method == Method::HEAD,
            // Only a read takes a part of a file (RFC 9110, section 14.2).
            range: if request.method == Method::GET { text(RANGE) } else { None },
            if_range: text(IF_RANGE),
            if_none_match: text(IF_NONE_MATCH),
        };
        let asks = ask.head || ask.range.is_some() || ask.if_none_match.is_some();
        asks.then(|| Box::new(ask))
    }
}

impl FileOut {
    pub(super) fn read(value: &Bound<'_, PyAny>, rules: &Rules) -> PyResult<Self> {
        let py = value.py();
        let folder: Option<String> = value.getattr(intern!(py, "folder"))?.extract()?;
        let path: Option<String> = value.getattr(intern!(py, "path"))?.extract()?;
        let name: Option<String> = value.getattr(intern!(py, "name"))?.extract()?;
        let inline: bool = value.getattr(intern!(py, "inline"))?.extract()?;
        let data = value.getattr(intern!(py, "data"))?;
        let source = match (folder, path) {
            (Some(folder), Some(path)) => {
                let Some((_, found)) = rules.folders.iter().find(|(one, _)| *one == folder) else {
                    return Err(PyValueError::new_err(format!(
                        "File.at({folder:?}, ..): [answers] folders of vector.toml has no {folder:?}"
                    )));
                };
                Source::Disk { folder: found.clone(), path }
            }
            _ => Source::Data(Bytes::copy_from_slice(data.cast::<PyBytes>()?.as_bytes())),
        };
        let name = match (name, &source) {
            (Some(name), _) => name,
            (None, Source::Disk { path, .. }) => path.clone(),
            (None, Source::Data(_)) => return Err(PyValueError::new_err("File.of needs a name")),
        };
        Ok(Self { source, shown: Shown::new(&name, inline) })
    }

    /// The answer to the request that `ask` describes.
    pub(crate) async fn serve(self: Box<Self>, ask: Box<FileAsk>) -> Response {
        match spawn_blocking(move || self.answer(&ask)).await {
            Ok(response) => response,
            Err(_) => Error::Internal.into(),
        }
    }

    fn answer(&self, ask: &FileAsk) -> Response {
        let (content, size, tag) = match &self.source {
            Source::Disk { folder, path } => {
                let Some((file, meta)) = open::file(folder, path) else {
                    return Error::NotFound.into();
                };
                let changed = meta.mtime().wrapping_mul(1_000_000_000).wrapping_add(meta.mtime_nsec());
                let tag = format!("\"{changed:x}-{:x}-{:x}\"", meta.len(), meta.ino());
                (Content::Disk(file), meta.len(), tag)
            }
            Source::Data(data) => {
                let digest = ring::digest::digest(&ring::digest::SHA256, data);
                let mut tag = String::from("\"");
                for byte in &digest.as_ref()[..16] {
                    tag.push_str(&format!("{byte:02x}"));
                }
                tag.push('"');
                (Content::Data(data.clone()), data.len() as u64, tag)
            }
        };
        let (response, start, length) = match head(ask, &self.shown, size, Some(tag)) {
            Head::Done(response) => return response,
            Head::Body(response, start, length) => (response, start, length),
        };
        if ask.head {
            return response;
        }
        match content {
            Content::Data(data) => {
                // Both are inside the data: the range was checked against its size.
                let start = usize::try_from(start).unwrap_or(0);
                response.body(data.slice(start..start + usize::try_from(length).unwrap_or(0)))
            }
            Content::Disk(file) if length <= SMALL => match read(&file, start, length) {
                Ok(body) => response.body(body),
                Err(()) => Error::Internal.into(),
            },
            Content::Disk(file) => response.parts(pieces(file, start, length)),
        }
    }
}

enum Content {
    Disk(File),
    Data(Bytes),
}

/// Exactly `length` bytes at `start`. An error when the file became shorter.
fn read(file: &File, start: u64, length: u64) -> Result<Vec<u8>, ()> {
    let mut body = vec![0; usize::try_from(length).map_err(|_| ())?];
    file.read_exact_at(&mut body, start).map_err(|_| ())?;
    Ok(body)
}

/// The bytes of a large file, read off the network thread, one piece for each
/// piece that the client takes.
fn pieces(file: File, start: u64, length: u64) -> Parts {
    let file = Arc::new(file);
    let (mut at, mut left) = (start, length);
    let mut reading: Option<JoinHandle<Result<Vec<u8>, ()>>> = None;
    Parts::new(Bytes::new(), move |context: &mut Context<'_>| {
        if let Some(task) = &mut reading {
            let Poll::Ready(done) = Pin::new(task).poll(context) else {
                return Poll::Pending;
            };
            reading = None;
            return Poll::Ready(Some(match done {
                Ok(Ok(piece)) => Ok(Bytes::from(piece)),
                _ => Err(Broken),
            }));
        }
        if left == 0 {
            return Poll::Ready(None);
        }
        let (file, offset, take) = (file.clone(), at, left.min(PIECE));
        at += take;
        left -= take;
        let mut task = spawn_blocking(move || read(&file, offset, take));
        let first = Pin::new(&mut task).poll(context);
        match first {
            Poll::Ready(Ok(Ok(piece))) => Poll::Ready(Some(Ok(Bytes::from(piece)))),
            Poll::Ready(_) => Poll::Ready(Some(Err(Broken))),
            Poll::Pending => {
                reading = Some(task);
                Poll::Pending
            }
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Wanted {
    All,
    /// The first and the last byte.
    Part(u64, u64),
    Outside,
}

/// One range. Several ranges and texts that are no range are passed over, as
/// RFC 9110 allows.
fn range_of(text: &str, size: u64) -> Wanted {
    let Some((first, last)) = text.strip_prefix("bytes=").and_then(|range| range.split_once('-')) else {
        return Wanted::All;
    };
    let number = |text: &str| {
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if digits { text.parse::<u64>().ok() } else { None }
    };
    match (number(first), number(last)) {
        (Some(start), None) if last.is_empty() => {
            if start < size { Wanted::Part(start, size - 1) } else { Wanted::Outside }
        }
        (Some(start), Some(end)) if start <= end => {
            if start < size { Wanted::Part(start, end.min(size - 1)) } else { Wanted::Outside }
        }
        (None, Some(tail)) if first.is_empty() => {
            if tail == 0 || size == 0 { Wanted::Outside } else { Wanted::Part(size.saturating_sub(tail), size - 1) }
        }
        _ => Wanted::All,
    }
}

fn matches_tag(wanted: &str, tag: &str) -> bool {
    wanted.split(',').map(str::trim).any(|one| one == "*" || one.strip_prefix("W/").unwrap_or(one) == tag)
}

/// The last part of a path, without control characters.
fn plain_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).take(MOST_NAME).collect();
    match clean.as_str() {
        "" | "." | ".." => "download".into(),
        _ => clean,
    }
}

/// RFC 6266: an ASCII `filename`, and `filename*` of RFC 8187 when the name is
/// not that.
fn disposition(name: &str, inline: bool) -> HeaderValue {
    let kind = if inline { "inline" } else { "attachment" };
    let safe = |c: char| (' '..='~').contains(&c) && !matches!(c, '"' | '\\' | '%');
    let ascii: String = name.chars().map(|c| if safe(c) { c } else { '_' }).collect();
    let mut line = format!("{kind}; filename=\"{ascii}\"");
    if ascii != name {
        line.push_str("; filename*=UTF-8''");
        for byte in name.bytes() {
            if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
                line.push(char::from(byte));
            } else {
                line.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    HeaderValue::from_str(&line).unwrap_or(HeaderValue::from_static("attachment"))
}

/// By the end of the name. An unknown end is bytes, which a browser only saves.
fn media_of(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map_or(String::new(), |(_, end)| end.to_ascii_lowercase());
    match end.as_str() {
        "pdf" => "application/pdf",
        "txt" | "log" | "md" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "xml" => "application/xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        _ => "application/octet-stream",
    }
}

/// What a browser can show without running anything of it. A file may come from
/// a user, so a page or an SVG is always saved.
fn may_show(media: &str) -> bool {
    let image = media.starts_with("image/") && media != "image/svg+xml";
    image
        || media.starts_with("audio/")
        || media.starts_with("video/")
        || media == "application/pdf"
        || media.starts_with("text/plain")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_one_part_of_the_file_or_none() {
        for (text, wanted) in [
            ("bytes=0-0", Wanted::Part(0, 0)),
            ("bytes=2-", Wanted::Part(2, 9)),
            ("bytes=-3", Wanted::Part(7, 9)),
            ("bytes=-30", Wanted::Part(0, 9)),
            ("bytes=5-99999999999999999999", Wanted::All),
            ("bytes=5-500", Wanted::Part(5, 9)),
            ("bytes=10-", Wanted::Outside),
            ("bytes=-0", Wanted::Outside),
            ("bytes=3-2", Wanted::All),
            ("bytes=0-1,3-4", Wanted::All),
            ("items=0-1", Wanted::All),
            ("bytes=+1-2", Wanted::All),
        ] {
            assert_eq!(range_of(text, 10), wanted, "{text}");
        }
        assert_eq!(range_of("bytes=0-", 0), Wanted::Outside);
    }

    #[test]
    fn a_name_is_data_and_never_a_header_or_a_path() {
        assert_eq!(plain_name("../../etc/passwd"), "passwd");
        assert_eq!(plain_name("C:\\x\\a.txt"), "a.txt");
        assert_eq!(plain_name("a\r\nSet-Cookie: x=1\0.txt"), "aSet-Cookie: x=1.txt");
        assert_eq!(plain_name(".."), "download");
        assert_eq!(disposition("a.pdf", false), "attachment; filename=\"a.pdf\"");
        assert_eq!(
            disposition("é\" x%.pdf", true),
            "inline; filename=\"__ x_.pdf\"; filename*=UTF-8''%C3%A9%22%20x%25.pdf"
        );
        assert!(!may_show(media_of("a.html")) && !may_show(media_of("a.svg")) && may_show(media_of("a.PNG")));
    }
}
