//! The message from the cells of `mail.send/1`: typed, checked, and owned, so the
//! async work does not borrow the call.
//!
//! Layout of the message cell (plain lists, see `.claude/stage4.md`, "Cells"). The
//! order is the one of the Python dataclass `Message` of 1.0.0:
//! `[to LIST TEXT, subject TEXT, text TEXT, html TEXT or NULL, cc LIST TEXT,
//!   bcc LIST TEXT, reply_to TEXT or NULL, attachments LIST of
//!   [file_name TEXT, data BYTES, content_type TEXT or NULL]]`.

use v2_sdk::{Args, Error};

use crate::address::{bad, one_line, plain_address};
use crate::kinds;

pub(crate) struct Message {
    pub(crate) to: Vec<String>,
    pub(crate) cc: Vec<String>,
    pub(crate) bcc: Vec<String>,
    pub(crate) subject: String,
    pub(crate) text: String,
    pub(crate) html: Option<String>,
    pub(crate) reply_to: Option<String>,
    pub(crate) attachments: Vec<Attachment>,
}

pub(crate) struct Attachment {
    pub(crate) file_name: String,
    pub(crate) content_type: String,
    pub(crate) data: Vec<u8>,
}

/// Reads `[message, key]`. The key is `None` or text; it only shapes the Message-ID.
pub(crate) fn read(args: Args<'_>) -> Result<(Message, Option<String>), Error> {
    let body = args.list(0)?;
    if body.len() != 8 {
        return Err(bad(
            "message",
            "the message has 8 fields: to, subject, text, html, cc, bcc, reply_to, attachments",
        ));
    }
    let to = addresses(body.list(0)?, "to")?;
    let subject = one_line(body.text(1)?, "subject", 200)?;
    let text = clean_text(body.text(2)?, "text")?;
    let html = match optional_text(&body, 3)? {
        Some(html) => Some(clean_text(&html, "html")?),
        None => None,
    };
    let cc = addresses(body.list(4)?, "cc")?;
    let bcc = addresses(body.list(5)?, "bcc")?;
    if to.is_empty() {
        return Err(bad("to", "send to at least one address"));
    }
    let reply_to = match optional_text(&body, 6)? {
        Some(address) => Some(plain_address(&address, "reply_to")?),
        None => None,
    };
    let attachments = attachments(body.list(7)?)?;
    let key = if args.is_null(1) {
        None
    } else {
        Some(args.text(1)?.to_owned())
    };
    if let Some(key) = &key {
        one_line(key, "key", 200)?;
    }
    let message = Message {
        to,
        cc,
        bcc,
        subject,
        text,
        html,
        reply_to,
        attachments,
    };
    Ok((message, key))
}

fn addresses(list: Args<'_>, field: &str) -> Result<Vec<String>, Error> {
    let mut found = Vec::with_capacity(list.len());
    for index in 0..list.len() {
        found.push(plain_address(list.text(index)?, field)?);
    }
    Ok(found)
}

fn clean_text(text: &str, field: &str) -> Result<String, Error> {
    if text.contains('\0') {
        return Err(bad(field, "use text without NUL bytes"));
    }
    Ok(text.to_owned())
}

fn optional_text(body: &Args<'_>, index: usize) -> Result<Option<String>, Error> {
    if body.is_null(index) {
        return Ok(None);
    }
    Ok(Some(body.text(index)?.to_owned()))
}

fn attachments(list: Args<'_>) -> Result<Vec<Attachment>, Error> {
    let mut found = Vec::with_capacity(list.len());
    for index in 0..list.len() {
        let item = list.list(index)?;
        if item.len() != 3 {
            return Err(bad(
                "attachment",
                "use [file name, bytes, content type or NULL]",
            ));
        }
        let file_name = file_name(item.text(0)?)?;
        let data = item.bytes(1)?.to_vec();
        let content_type = if item.is_null(2) {
            kinds::guess(&file_name).to_owned()
        } else {
            content_type(item.text(2)?)?
        };
        found.push(Attachment {
            file_name,
            content_type,
            data,
        });
    }
    Ok(found)
}

/// A content type such as `application/pdf`. Lower case, one slash, no spaces.
fn content_type(text: &str) -> Result<String, Error> {
    let lower = text.to_ascii_lowercase();
    let token = |part: &str| {
        !part.is_empty()
            && part.len() <= 127
            && part
                .chars()
                .enumerate()
                .all(|(i, c)| c.is_ascii_alphanumeric() || (i > 0 && "!#$&^_.+-".contains(c)))
    };
    match lower.split_once('/') {
        Some((main, sub)) if token(main) && token(sub) => Ok(lower),
        _ => Err(bad(
            "attachment",
            "give a content type such as application/pdf, or NULL",
        )),
    }
}

/// The name the reader sees: the last part of the path, without the characters that
/// break a header or hide the real name (control and invisible format characters).
/// Cut to 120 characters.
pub(crate) fn file_name(value: &str) -> Result<String, Error> {
    let base = value.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !is_hidden(*c) && !"\"<>|:*?\\".contains(*c))
        .collect();
    let trimmed: String = clean
        .trim_matches(|c: char| c == ' ' || c == '.')
        .chars()
        .take(120)
        .collect();
    if trimmed.is_empty() {
        return Err(bad("attachment", "give the file a name"));
    }
    Ok(trimmed)
}

/// Invisible or direction-changing characters that could make a file name lie.
pub(crate) fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{2028}' | '\u{2029}')
}
