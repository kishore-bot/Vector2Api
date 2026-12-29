//! Who gets a text message or a push message, and how long it may be. No error
//! says a number, a device token or a text.

use v2_sdk::Error;

use crate::errors::invalid;

/// Characters of one text message.
pub(crate) const MAX_SMS: usize = 1600;
/// Bytes of the title and the text of a push; Firebase takes 4096 for a message.
pub(crate) const MAX_PUSH_BYTES: usize = 4000;
/// Devices of one send.
pub(crate) const MAX_DEVICES: usize = 10;

/// E.164: `+`, then 7 to 15 digits, the first not 0.
pub(crate) fn phone(number: &str) -> Result<(), Error> {
    let digits = number.strip_prefix('+').unwrap_or("");
    let ok = (7..=15).contains(&digits.len()) && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit());
    if ok { Ok(()) } else { Err(invalid("pass phone= in E.164 form: + and 7 to 15 digits")) }
}

pub(crate) fn device(token: &str) -> Result<(), Error> {
    let ok = !token.is_empty()
        && token.len() <= 4096
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b"_:%.-".contains(&b));
    if ok { Ok(()) } else { Err(invalid("devices= holds a text that is not a device token")) }
}

pub(crate) fn sms_length(text: &str) -> Result<(), Error> {
    if text.chars().count() <= MAX_SMS {
        Ok(())
    } else {
        Err(invalid(format!("this user gets SMS for this kind; the text may have {MAX_SMS} characters")))
    }
}

pub(crate) fn push_length(title: &str, text: &str) -> Result<(), Error> {
    if title.len() + text.len() <= MAX_PUSH_BYTES {
        Ok(())
    } else {
        Err(invalid(format!("this user gets push for this kind; title and text may have {MAX_PUSH_BYTES} bytes")))
    }
}
