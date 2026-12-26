//! The Date header, the Message-ID and MIME boundaries. Random values come from the
//! operating system (getrandom). A key of the caller only shapes the Message-ID.

use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use v2_sdk::Error;

const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The current time as an RFC 2822 date in UTC, such as `Sat, 26 Dec 2026 10:00:00 +0000`.
pub(crate) fn date_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil(days);
    let weekday = DAYS[days.rem_euclid(7) as usize];
    format!(
        "{weekday}, {day:02} {} {year} {:02}:{:02}:{:02} +0000",
        MONTHS[(month - 1) as usize],
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The calendar date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `<hex@domain>`. With a key the hex is a hash of the key, so the same key gives the
/// same id; without one it is random. The id does not stop a second send of the same key.
pub(crate) fn message_id(domain: &str, key: Option<&str>) -> Result<String, Error> {
    let hex = match key {
        Some(key) => hex(&Sha256::digest(key.as_bytes())[..16]),
        None => random_hex(16)?,
    };
    Ok(format!("<{hex}@{domain}>"))
}

/// A MIME boundary: letters and digits, so it can never match the base64 body.
pub(crate) fn boundary() -> Result<String, Error> {
    Ok(format!("v2-{}", random_hex(12)?))
}

fn random_hex(bytes: usize) -> Result<String, Error> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer)
        .map_err(|_| Error::failed("no_random", "the system gave no random bytes"))?;
    Ok(hex(&buffer))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
