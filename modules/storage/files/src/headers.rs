//! The headers of a stored file that is sent under the origin of the API, and the
//! `Range` of a request. The file was uploaded by a client, so it may be a page
//! with a script: the browser gets it in a sandbox, and saves what it cannot show
//! without running code.

/// No script, no plugin, an origin of its own.
const SANDBOX: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

fn type_of(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map(|(_, end)| end.to_ascii_lowercase());
    match end.as_deref() {
        Some("txt") => "text/plain; charset=utf-8",
        Some("html" | "htm") => "text/html",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("svg") => "image/svg+xml",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

pub(crate) fn download(name: &str) -> Vec<(&'static str, String)> {
    let kind = type_of(name);
    let mut headers = vec![
        ("content-type", kind.to_owned()),
        ("x-content-type-options", "nosniff".to_owned()),
        ("content-security-policy", SANDBOX.to_owned()),
        ("cache-control", "private, no-store".to_owned()),
    ];
    let inline = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "text/plain; charset=utf-8"];
    if !inline.contains(&kind) && !kind.starts_with("audio/") && !kind.starts_with("video/") {
        headers.push(("content-disposition", "attachment".to_owned()));
    }
    headers
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Range {
    Whole,
    /// The first byte and the byte after the last.
    Part(u64, u64),
    Outside,
}

/// One `bytes=` range. Anything else is ignored, as RFC 9110 allows.
pub(crate) fn range(header: Option<&str>, size: u64) -> Range {
    let spec = header.and_then(|header| header.trim().strip_prefix("bytes="));
    let Some((first, last)) = spec.and_then(|spec| spec.split_once('-')) else { return Range::Whole };
    let number = |text: &str| {
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| text.parse::<u64>().unwrap_or(u64::MAX))
    };
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        return match number(last) {
            Some(0) => Range::Outside,
            Some(_) if size == 0 => Range::Outside,
            Some(length) => Range::Part(size.saturating_sub(length), size),
            None => Range::Whole,
        };
    }
    let Some(start) = number(first) else { return Range::Whole };
    let end = match number(last) {
        Some(end) if end >= start => end.saturating_add(1),
        None if last.is_empty() => u64::MAX,
        _ => return Range::Whole,
    };
    if start >= size { Range::Outside } else { Range::Part(start, end.min(size)) }
}
