//! Ids, lease tokens and the hash of the key against double jobs.

use sha2::{Digest, Sha256};
use v2_sdk::Error;

fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::failed("E_INTERNAL", "the system gave no random bytes"))?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        // Writing into a String cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A new UUID of version 4.
pub(crate) fn uuid() -> Result<String, Error> {
    let mut bytes = random::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let text = hex(&bytes);
    Ok(format!("{}-{}-{}-{}-{}", &text[..8], &text[8..12], &text[12..16], &text[16..20], &text[20..]))
}

/// The id of a job that belongs to a batch or a saga. It is a UUID of version 8,
/// so an ordinary job is told apart without a look at the database.
pub(crate) fn member() -> Result<String, Error> {
    let mut id = uuid()?.into_bytes();
    id[14] = b'8';
    String::from_utf8(id).map_err(|_| Error::failed("E_INTERNAL", "the id is no text"))
}

pub(crate) fn marked(id: &str) -> bool {
    id.as_bytes().get(14) == Some(&b'8')
}

/// Whether a text of a caller can be an id. The database refuses another one with
/// an error that says nothing to the caller.
pub(crate) fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// The proof that a worker holds a job.
pub(crate) fn token() -> Result<String, Error> {
    Ok(hex(&random::<16>()?))
}

/// The value of the `dedupe` column for a key. The parts are told apart, so no two
/// sets of texts give the same hash.
pub(crate) fn dedupe(tenant: &str, name: &str, key: &str) -> String {
    let mut hash = Sha256::new();
    for part in [tenant, name, key] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("k:{}", hex(&hash.finalize()))
}

/// A number from 0 to 1, for the random part of a pause.
pub(crate) fn fraction() -> f64 {
    random::<2>().map_or(0.5, |bytes| f64::from(u16::from_le_bytes(bytes)) / f64::from(u16::MAX))
}

#[cfg(test)]
mod tests {
    use super::{dedupe, is_uuid, marked, member, uuid};

    #[test]
    fn ids_and_keys() {
        let id = uuid().expect("random");
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
        assert!(!marked(&id));
        assert!(is_uuid(&id));
        assert!(!is_uuid(&"x".repeat(36)));
        assert!(!is_uuid(""));
        assert!(marked(&member().expect("random")));
        assert_ne!(dedupe("a", "bc", "d"), dedupe("ab", "c", "d"));
    }
}
