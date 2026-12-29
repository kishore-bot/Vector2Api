//! The type of a file by the end of its name, from a fixed table, and whether its
//! name carries a hash of its content.

/// The type of `name`. An unknown end is plain bytes.
pub(crate) fn of(name: &str) -> &'static str {
    let Some((_, end)) = name.rsplit_once('.') else {
        return "application/octet-stream";
    };
    match &*end.to_ascii_lowercase() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "xml" => "text/xml; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

/// `app.3f9a2b1c.js` or `app-3f9a2b1c.css`: eight or more hex digits, one of them
/// a number, before the end of the name.
pub(crate) fn hashed(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name);
    let Some((stem, end)) = file.rsplit_once('.') else { return false };
    let Some(at) = stem.rfind(['.', '-']) else { return false };
    let hash = &stem[at + 1..];
    !end.is_empty()
        && hash.len() >= 8
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && hash.bytes().any(|b| b.is_ascii_digit())
}
