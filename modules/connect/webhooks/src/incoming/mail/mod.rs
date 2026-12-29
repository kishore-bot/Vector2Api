//! Bounded MIME reader for signed gateway deliveries. It treats HTML as text.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use head::{Head, split};

mod address;
mod head;
mod params;
#[cfg(test)]
mod tests;
mod words;

const MAX_MAIL: usize = 256 * 1024;
const MAX_PART: usize = 128 * 1024;
const MAX_TEXT: usize = 32 * 1024;
const MAX_DEPTH: usize = 8;
const MAX_PARTS: usize = 32;
const MAX_RECIPIENTS: usize = 64;
/// Characters of the subject, the message id and a shown name; the rest is cut.
const MAX_SHOWN: usize = 998;
const MAX_NAME_BYTES: usize = 100;

type Result<T> = std::result::Result<T, &'static str>;

/// The gateway sends signed JSON with raw MIME in base64 and optional reported results.
pub(super) fn read(wire: &Map<String, Value>) -> Result<Map<String, Value>> {
    let encoded = wire.get("raw").and_then(Value::as_str).ok_or("a mail delivery needs raw MIME in base64")?;
    if encoded.len() > MAX_MAIL.div_ceil(3) * 4 {
        return Err("the mail exceeds 256 KiB");
    }
    let raw = STANDARD.decode(encoded).map_err(|_| "the raw MIME is not base64")?;
    if raw.len() > MAX_MAIL {
        return Err("the mail exceeds 256 KiB");
    }
    let (headers, _) = split(&raw)?;
    let mut mail = Mail::default();
    part(&raw, 0, &mut mail)?;
    let reported = |name: &str| match wire.get(name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) if text.len() <= 32 && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'-') => Ok(text.clone()),
        _ => Err("send short SPF, DKIM and DMARC results as text"),
    };
    let sender = address::list(headers.one("from")?.unwrap_or_default(), 1).pop().unwrap_or_default();
    let recipients: Vec<String> = headers.all("to").chain(headers.all("cc"))
        .flat_map(|line| address::list(line, MAX_RECIPIENTS))
        .map(|one| one.address)
        .take(MAX_RECIPIENTS)
        .collect();
    let value = json!({
        "sender": sender.address,
        "sender_name": shortened(&sender.name),
        "recipients": recipients,
        "subject": shortened(&words::decode(headers.one("subject")?.unwrap_or_default())),
        "message_id": shortened(headers.one("message-id")?.unwrap_or_default()),
        "text": mail.text,
        "html": mail.html,
        "attachments": mail.attachments,
        "spf": reported("spf")?,
        "dkim": reported("dkim")?,
        "dmarc": reported("dmarc")?,
        "automatic": automatic(&headers),
    });
    match value {
        Value::Object(value) => Ok(value),
        _ => Err("the mail delivery could not be read"),
    }
}

fn shortened(text: &str) -> String {
    text.chars().take(MAX_SHOWN).collect()
}

/// Mail that no program may answer by itself: it would answer back for ever.
fn automatic(head: &Head) -> bool {
    head.all("auto-submitted").any(|word| !word.eq_ignore_ascii_case("no"))
        || head.all("precedence").any(|word| {
            ["bulk", "junk", "list", "auto_reply"].iter().any(|one| word.eq_ignore_ascii_case(one))
        })
        // A bounce has an empty return path.
        || head.all("return-path").any(|path| path == "<>")
}

#[derive(Default)]
struct Mail {
    parts: usize,
    text: String,
    html: String,
    attachments: Vec<Value>,
}

fn part(raw: &[u8], depth: usize, mail: &mut Mail) -> Result<()> {
    mail.parts += 1;
    if depth >= MAX_DEPTH || mail.parts > MAX_PARTS {
        return Err("the MIME message has too many levels or parts");
    }
    let (headers, body) = split(raw)?;
    let kind = headers.one("content-type")?.unwrap_or("text/plain");
    let media = kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let token = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b));
    if !media.split_once('/').is_some_and(|(kind, subtype)| token(kind) && token(subtype)) {
        return Err("the MIME media type is invalid");
    }
    let encoding = headers.one("content-transfer-encoding")?.unwrap_or("7bit").to_ascii_lowercase();
    if media.starts_with("multipart/") {
        if !matches!(encoding.as_str(), "7bit" | "8bit" | "binary") {
            return Err("a multipart MIME body cannot have transfer encoding");
        }
        let boundary = params::plain(kind, "boundary").ok_or("the MIME multipart has no boundary")?;
        return multipart(body, &boundary, depth, mail);
    }
    if body.len() > MAX_PART * 2 {
        return Err("the encoded MIME part exceeds its size limit");
    }
    let data = decode(body, &encoding)?;
    if data.len() > MAX_PART {
        return Err("the MIME part exceeds 128 KiB");
    }
    let disposition = headers.one("content-disposition")?.unwrap_or_default();
    let filename = params::file_name(disposition, "filename").or_else(|| params::file_name(kind, "name"));
    let is_attachment = disposition.split(';').next().is_some_and(|word| word.trim().eq_ignore_ascii_case("attachment"));
    if is_attachment || filename.is_some() || !matches!(media.as_str(), "text/plain" | "text/html") {
        let index = mail.attachments.len() + 1;
        let name = safe_filename(index, &filename.unwrap_or_default());
        mail.attachments.push(json!({"name":name,"media_type": media,"data":STANDARD.encode(data)}));
        return Ok(());
    }
    let charset = params::plain(kind, "charset").unwrap_or_else(|| "utf-8".into());
    let text = words::charset(&charset, &data)
        .ok_or("use UTF-8, US-ASCII, ISO-8859-1 or windows-1252 MIME text, with bytes that fit it")?;
    let target = if media == "text/html" { &mut mail.html } else { &mut mail.text };
    if target.len() + text.len() > MAX_TEXT {
        return Err("the text or HTML exceeds 32 KiB");
    }
    target.push_str(&text);
    Ok(())
}

fn multipart(body: &[u8], boundary: &str, depth: usize, mail: &mut Mail) -> Result<()> {
    if !(1..=70).contains(&boundary.len()) || !boundary.bytes().all(|byte| byte.is_ascii_graphic() || byte == b' ') {
        return Err("the MIME multipart boundary is invalid");
    }
    let label = format!("--{boundary}");
    let closing = format!("{label}--");
    let mut start = None;
    let mut offset = 0;
    for line in body.split_inclusive(|byte| *byte == b'\n') {
        let line_end = line.trim_ascii_end();
        if line_end == label.as_bytes() || line_end == closing.as_bytes() {
            if let Some(start) = start {
                let segment: &[u8] = &body[start..offset];
                let segment = segment.strip_suffix(b"\r\n").or_else(|| segment.strip_suffix(b"\n")).unwrap_or(segment);
                part(segment, depth + 1, mail)?;
            }
            if line_end == closing.as_bytes() {
                return if start.is_some() { Ok(()) } else { Err("the MIME multipart is empty") };
            }
            start = Some(offset + line.len());
        }
        offset += line.len();
    }
    Err("the final MIME boundary is missing")
}

/// The last part of the name that was sent, decoded, with nothing that means
/// something to a file system. The number in front keeps names apart, and no
/// name starts with a dot or is a device of Windows.
fn safe_filename(index: usize, given: &str) -> String {
    let name = given.rsplit(['/', '\\']).next().unwrap_or_default().trim_matches(['.', ' ']);
    let mut label = String::new();
    for letter in name.chars() {
        let letter = if letter.is_alphanumeric() || matches!(letter, '.' | '-' | '_') { letter } else { '_' };
        if label.len() + letter.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        label.push(letter);
    }
    let mut safe = format!("attachment-{index}");
    let label = label.trim_end_matches('.');
    if !label.is_empty() {
        safe.push('-');
        safe.push_str(label);
    }
    safe
}

fn decode(body: &[u8], encoding: &str) -> Result<Vec<u8>> {
    match encoding {
        "7bit" | "8bit" | "binary" => Ok(body.to_vec()),
        "base64" => {
            let plain: Vec<u8> = body.iter().copied().filter(|byte| !byte.is_ascii_whitespace()).collect();
            STANDARD.decode(plain).map_err(|_| "a MIME part is not valid base64")
        }
        "quoted-printable" => quoted(body),
        _ => Err("the MIME part has an unsupported transfer encoding"),
    }
}

fn quoted(mut body: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some((&byte, rest)) = body.split_first() {
        body = rest;
        if byte != b'=' {
            out.push(byte);
        } else if let Some(tail) = body.strip_prefix(b"\r\n").or_else(|| body.strip_prefix(b"\n")) {
            body = tail;
        } else {
            let hex = body.get(..2).ok_or("a MIME quoted-printable part is incomplete")?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return Err("a MIME quoted-printable part is invalid");
            }
            let digits = std::str::from_utf8(hex).map_err(|_| "a MIME quoted-printable part is invalid")?;
            let value = u8::from_str_radix(digits, 16).map_err(|_| "a MIME quoted-printable part is invalid")?;
            out.push(value);
            body = &body[2..];
        }
    }
    Ok(out)
}
