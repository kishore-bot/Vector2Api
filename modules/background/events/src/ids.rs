//! Ids and lease tokens. An event id starts with its time, so ids sort by age.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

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

/// A UUID of version 7. Within one process each is later than the one before, so
/// events of one command keep the order in which they were sent.
pub(crate) fn uuid() -> Result<String, Error> {
    // The time in microseconds, never the same twice in this process.
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |past| past.as_micros() as u64);
    let before = LAST.try_update(Relaxed, Relaxed, |last| Some(now.max(last + 1))).unwrap_or(0);
    let at = now.max(before + 1);
    let (millis, micros) = (at / 1000, at % 1000);
    let mut bytes = random::<16>()?;
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    bytes[6] = 0x70 | (micros >> 8) as u8;
    bytes[7] = micros as u8;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let text = hex(&bytes);
    Ok(format!("{}-{}-{}-{}-{}", &text[..8], &text[8..12], &text[12..16], &text[16..20], &text[20..]))
}

/// The proof that a worker holds a delivery.
pub(crate) fn token() -> Result<String, Error> {
    Ok(hex(&random::<16>()?))
}

/// A number from 0 to 1, for the random part of a pause.
pub(crate) fn fraction() -> f64 {
    random::<2>().map_or(0.5, |bytes| f64::from(u16::from_le_bytes(bytes)) / f64::from(u16::MAX))
}

#[cfg(test)]
mod tests {
    use super::uuid;

    #[test]
    fn ids_grow() {
        let (first, second) = (uuid().expect("random"), uuid().expect("random"));
        assert!(first < second, "{first} {second}");
        assert_eq!(first.as_bytes()[14], b'7');
    }
}
