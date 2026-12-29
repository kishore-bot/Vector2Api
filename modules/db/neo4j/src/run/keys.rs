//! Keys as the driver makes and compares them.

use std::time::{SystemTime, UNIX_EPOCH};

use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;

/// A key value in a form that a map can hold. A UUID is compared without case.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Int(i64),
    Text(String),
}

/// # Errors
/// The value cannot be a key of this kind.
pub(crate) fn key_of(kind: Kind, datum: &Datum) -> Result<Key, Fault> {
    match datum {
        Datum::Int(number) | Datum::Duration(number) => Ok(Key::Int(*number)),
        Datum::Text(text) if kind == Kind::Uuid => Ok(Key::Text(text.to_ascii_lowercase())),
        Datum::Text(text) => Ok(Key::Text(text.to_string())),
        _ => Err(Fault::Form("a key is a number or a text, and never empty".into())),
    }
}

/// A UUID of version 7: the time in milliseconds, then random bytes.
///
/// # Errors
/// The system gives no random bytes.
pub(crate) fn uuid7() -> Result<String, Fault> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX));
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Fault::Broken("no random bytes for a new UUID".into()))?;
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    bytes[6] = 0x70 | (bytes[6] & 0x0f);
    bytes[8] = 0x80 | (bytes[8] & 0x3f);
    let hex = bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}
