//! Builds the bytes of one message: the headers, the text and HTML bodies (base64), and
//! the attachments. Only ASCII leaves this file, so the relay needs no 8BITMIME.
//! Bcc is never written to a header.

use v2_sdk::Error;

use crate::encode::base64_lines;
use crate::ids::boundary;
use crate::message::{Attachment, Message};
use crate::settings::MailSettings;
use crate::words::{address_line, filename_params, subject_line};

/// The envelope recipients: To, Cc and Bcc without repeats, in that order.
pub(crate) fn recipients(message: &Message) -> Vec<String> {
    let mut all: Vec<String> =
        Vec::with_capacity(message.to.len() + message.cc.len() + message.bcc.len());
    for address in message.to.iter().chain(&message.cc).chain(&message.bcc) {
        if !all.contains(address) {
            all.push(address.clone());
        }
    }
    all
}

/// The whole message. `sender` is the envelope sender and the From address.
pub(crate) fn build(
    message: &Message,
    settings: &MailSettings,
    message_id: &str,
    date: &str,
) -> Result<Vec<u8>, Error> {
    let attachment_bytes: usize = message.attachments.iter().map(|a| a.data.len()).sum();
    if attachment_bytes > settings.max_attachment_bytes {
        return Err(crate::address::bad(
            "attachments",
            &format!("at most {} bytes in all", settings.max_attachment_bytes),
        ));
    }
    let mut out = String::new();
    out.push_str(&format!("From: {}\r\n", settings.sender));
    out.push_str(&address_line("To", &message.to));
    if !message.cc.is_empty() {
        out.push_str(&address_line("Cc", &message.cc));
    }
    if let Some(reply_to) = &message.reply_to {
        out.push_str(&format!("Reply-To: {reply_to}\r\n"));
    }
    out.push_str(&subject_line(&message.subject));
    out.push_str(&format!("Date: {date}\r\n"));
    out.push_str(&format!("Message-ID: {message_id}\r\n"));
    out.push_str("MIME-Version: 1.0\r\n");
    if message.attachments.is_empty() {
        out.push_str(&body(message)?);
    } else {
        let mixed = boundary()?;
        out.push_str(&format!(
            "Content-Type: multipart/mixed; boundary=\"{mixed}\"\r\n\r\n"
        ));
        out.push_str(&format!("--{mixed}\r\n"));
        out.push_str(&body(message)?);
        for attachment in &message.attachments {
            out.push_str(&format!("--{mixed}\r\n"));
            out.push_str(&attachment_part(attachment));
        }
        out.push_str(&format!("--{mixed}--\r\n"));
    }
    if out.len() > settings.max_message_bytes {
        return Err(crate::address::bad(
            "message",
            &format!(
                "the message is more than the {} bytes allowed",
                settings.max_message_bytes
            ),
        ));
    }
    Ok(out.into_bytes())
}

/// The text part, or the alternative pair of text and HTML. Headers included.
fn body(message: &Message) -> Result<String, Error> {
    let Some(html) = &message.html else {
        return Ok(text_part("text/plain", &message.text));
    };
    let alternative = boundary()?;
    let mut out =
        format!("Content-Type: multipart/alternative; boundary=\"{alternative}\"\r\n\r\n");
    out.push_str(&format!("--{alternative}\r\n"));
    out.push_str(&text_part("text/plain", &message.text));
    out.push_str(&format!("--{alternative}\r\n"));
    out.push_str(&text_part("text/html", html));
    out.push_str(&format!("--{alternative}--\r\n"));
    Ok(out)
}

/// Headers and base64 body of one text part.
fn text_part(kind: &str, text: &str) -> String {
    // Line ends become CRLF before encoding, so the text reads the same on every client.
    let crlf = text.replace("\r\n", "\n").replace('\n', "\r\n");
    format!(
        "Content-Type: {kind}; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
        base64_lines(crlf.as_bytes())
    )
}

fn attachment_part(attachment: &Attachment) -> String {
    let mut out = format!("Content-Type: {};\r\n", attachment.content_type);
    out.push_str(&join_params(&filename_params(
        "name",
        &attachment.file_name,
    )));
    out.push_str("Content-Disposition: attachment;\r\n");
    out.push_str(&join_params(&filename_params(
        "filename",
        &attachment.file_name,
    )));
    out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
    out.push_str(&base64_lines(&attachment.data));
    out
}

/// Parameters, one per line, folded with a leading space, ending with CRLF.
fn join_params(params: &[String]) -> String {
    let mut out = String::new();
    for (index, param) in params.iter().enumerate() {
        out.push(' ');
        out.push_str(param);
        out.push_str(if index + 1 < params.len() {
            ";\r\n"
        } else {
            "\r\n"
        });
    }
    out
}
