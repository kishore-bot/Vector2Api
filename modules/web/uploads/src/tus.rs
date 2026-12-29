//! The words of tus 1.0: the headers of a request, the answers and the metadata.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use v2_sdk::{Args, Error, Val};

pub(crate) const VERSION: &str = "1.0.0";
pub(crate) const PART_TYPE: &str = "application/offset+octet-stream";
/// The longest `Upload-Metadata`, in bytes.
pub(crate) const MOST_METADATA: usize = 4096;

/// What a request says. A header that came twice counts as not given.
#[derive(Debug, Default)]
pub(crate) struct Asked {
    pub method: String,
    pub id: String,
    pub version: Option<String>,
    pub length: Option<String>,
    pub deferred: bool,
    pub offset: Option<String>,
    pub metadata: Option<String>,
    pub content_type: Option<String>,
    /// The number of the body, for `engine.body/1`.
    pub body: Option<i64>,
}

/// Reads `[method, path, query, headers, asker, body]`, where the body of a POST
/// or PATCH is the number of its pieces.
pub(crate) fn read(args: Args<'_>) -> Result<Asked, Error> {
    let query = args.text(2)?;
    let id = query.split('&').find_map(|part| part.strip_prefix("id=")).unwrap_or("");
    let mut asked = Asked { method: args.text(0)?.to_owned(), id: id.to_owned(), ..Asked::default() };
    let mut replaced = None;
    let mut seen = Vec::new();
    let headers = args.list(3)?;
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        let (name, value) = (pair.text(0)?, pair.text(1)?);
        let slot = match name {
            "tus-resumable" => &mut asked.version,
            "upload-length" => &mut asked.length,
            "upload-offset" => &mut asked.offset,
            "upload-metadata" => &mut asked.metadata,
            "content-type" => &mut asked.content_type,
            "x-http-method-override" => &mut replaced,
            "upload-defer-length" => {
                asked.deferred = true;
                continue;
            }
            _ => continue,
        };
        *slot = (!seen.contains(&name)).then(|| value.to_owned());
        seen.push(name);
    }
    // Only a POST may stand for another method.
    if asked.method == "POST"
        && let Some(method) = replaced
        && matches!(&*method, "PATCH" | "DELETE" | "HEAD")
    {
        asked.method = method;
    }
    // Only POST and PATCH take the body in pieces; the others have none.
    asked.body = args.int(5).ok();
    Ok(asked)
}

/// A whole number of a header, digits only.
pub(crate) fn number(text: Option<&str>) -> Option<u64> {
    let text = text?.trim();
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

/// An answer to the client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub status: i64,
    pub headers: Vec<(&'static str, String)>,
    pub message: &'static str,
}

impl Answer {
    pub(crate) fn new(status: i64) -> Self {
        let headers = vec![("tus-resumable", VERSION.to_owned()), ("cache-control", "no-store".to_owned())];
        Self { status, headers, message: "" }
    }

    /// An error. The message says what the client must change.
    pub(crate) fn refuse(status: i64, message: &'static str) -> Self {
        Self { message, ..Self::new(status) }
    }

    pub(crate) fn header(mut self, name: &'static str, value: impl ToString) -> Self {
        self.headers.push((name, value.to_string()));
        self
    }

    /// `[status, headers, body]`.
    pub(crate) fn value(mut self) -> Val {
        let body = if self.message.is_empty() {
            Val::Null
        } else {
            self.headers.push(("content-type", "text/plain; charset=utf-8".to_owned()));
            Val::Bytes(self.message.as_bytes().to_vec())
        };
        let headers = self.headers.into_iter().map(|(name, value)| Val::list([Val::from(name), Val::Text(value)]));
        Val::list([Val::Int(self.status), Val::list(headers), body])
    }
}

/// The name and the type that `Upload-Metadata` gives, made safe to keep:
/// `key base64,key base64`. A part that cannot be read is left out.
pub(crate) fn metadata(header: &str) -> (String, String) {
    let (mut name, mut kind) = (String::new(), String::new());
    for item in header.split(',') {
        let Some((key, value)) = item.trim().split_once(' ') else { continue };
        let Some(value) = STANDARD.decode(value.trim()).ok().and_then(|bytes| String::from_utf8(bytes).ok()) else {
            continue;
        };
        match key {
            "filename" | "name" => name = value.chars().filter(|c| !c.is_control()).take(255).collect(),
            "filetype" | "type" => kind = value,
            _ => {}
        }
    }
    let plain = kind.len() <= 100
        && kind.split_once('/').is_some_and(|(main, sub)| {
            let token = |part: &str| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
            };
            token(main) && token(sub)
        });
    if !plain {
        kind = "application/octet-stream".into();
    }
    (name, kind)
}

/// The end of the name for the stored file, from the name of the client: `.jpg`.
pub(crate) fn ending(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, end)) if (1..=8).contains(&end.len()) && end.bytes().all(|b| b.is_ascii_alphanumeric()) => {
            format!(".{}", end.to_ascii_lowercase())
        }
        _ => String::new(),
    }
}
