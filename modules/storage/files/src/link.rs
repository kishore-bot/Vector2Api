//! `files.link/1`: a signed link or a share link,
//! `[method, path, query, headers, asker, body]` -> `[status, headers, body]`.
//! Public: the signature of the link is the permission. It names one file and
//! stops after its time, and the storage module checks both.

use percent_encoding::percent_decode_str;
use v2_sdk::{Args, Call, Error, Flow, Reply, Val, Work};

use crate::State;
use crate::headers::{self, Range};
use crate::store::pieces;

/// What a request says that matters here.
struct Asked {
    head: bool,
    link: String,
    name: String,
    range: Option<String>,
    if_range: Option<String>,
}

/// The name of the file in the query of a link, for its type.
pub(crate) fn name_of(query: &str) -> String {
    let path = query.split('&').find_map(|part| part.strip_prefix("p=")).unwrap_or("");
    percent_decode_str(path).decode_utf8_lossy().into_owned()
}

fn read(args: Args<'_>) -> Result<Asked, Error> {
    let query = args.text(2)?;
    let mut asked = Asked {
        head: args.text(0)? == "HEAD",
        link: format!("{}?{query}", args.text(1)?),
        name: name_of(query),
        range: None,
        if_range: None,
    };
    let headers = args.list(3)?;
    for at in 0..headers.len() {
        let pair = headers.list(at)?;
        let slot = match pair.text(0)? {
            "range" => &mut asked.range,
            "if-range" => &mut asked.if_range,
            _ => continue,
        };
        *slot = Some(pair.text(1)?.to_owned());
    }
    Ok(asked)
}

/// The status, the headers, and the first byte and the byte after the last.
pub(crate) type Head = (i64, Vec<(&'static str, String)>, Option<(u64, u64)>);

/// The status, the headers and the part of the file for a file of `size` bytes.
/// `None` for the part: the whole file.
pub(crate) fn answer_head(
    name: &str,
    size: u64,
    etag: Option<&str>,
    range: Option<&str>,
    if_range: Option<&str>,
) -> Head {
    let mut found = headers::download(name);
    found.push(("accept-ranges", "bytes".to_owned()));
    if let Some(etag) = etag {
        found.push(("etag", etag.to_owned()));
    }
    // `If-Range` with another mark means the client has parts of an older file.
    let current = if_range.is_none_or(|tag| Some(tag) == etag);
    match headers::range(range.filter(|_| current), size) {
        Range::Whole => (200, found, None),
        Range::Part(start, end) => {
            found.push(("content-range", format!("bytes {start}-{}/{size}", end - 1)));
            (206, found, Some((start, end)))
        }
        Range::Outside => {
            found.push(("content-range", format!("bytes */{size}")));
            (416, found, None)
        }
    }
}

fn list_of(status: i64, headers: Vec<(&'static str, String)>) -> Vec<Val> {
    let headers = headers.into_iter().map(|(name, value)| Val::list([Val::from(name), Val::Text(value)]));
    vec![Val::Int(status), Val::list(headers)]
}

fn whole(head: Vec<Val>, body: Val) -> Reply {
    Reply::Value(Val::list(head.into_iter().chain([body])))
}

/// Every byte of a small flow.
async fn all(mut flow: Flow) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    while let Some(block) = flow.next().await? {
        for piece in pieces(block.values())? {
            bytes.extend(piece);
        }
    }
    Ok(bytes)
}

pub(crate) fn http(call: Call<std::sync::Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(read);
    Box::pin(async move {
        let asked = asked?;
        let (size, etag) = state.store.link_stat(&asked.link).await?;
        let (status, mut headers, span) =
            answer_head(&asked.name, size, etag.as_deref(), asked.range.as_deref(), asked.if_range.as_deref());
        if asked.head || status == 416 {
            if status != 416 {
                let length = span.map_or(size, |(start, end)| end - start);
                headers.push(("content-length", length.to_string()));
            }
            // A 416 is not an answer to HEAD here, so it states no length.
            return Ok(whole(list_of(status, headers), Val::Null));
        }
        let length = span.map_or(size, |(start, end)| end - start);
        let flow = state.store.linked(&asked.link, span).await?;
        let head = list_of(status, headers);
        // A small file is answered as bytes, so it takes no seat of `max_live`.
        if length <= state.config.small {
            return Ok(whole(head, Val::Bytes(all(flow).await?)));
        }
        Ok(Reply::giving(head, flow))
    })
}
