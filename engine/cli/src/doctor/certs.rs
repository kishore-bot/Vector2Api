//! The dates of a certificate. Only `Validity` is read from the DER.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use super::report::Report;

const DAY: i64 = 24 * 60 * 60;
const SOON_DAYS: i64 = 30;
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

/// What a PEM file is used as.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    /// The server's own chain: every certificate must be valid.
    Chain,
    /// Authorities to trust: one valid certificate is enough.
    Trusted,
}

/// Looks at every certificate of the PEM file at `path`.
pub(super) fn check(report: &mut Report, name: &str, path: &Path, used_as: Use) {
    let shown = path.display();
    let fix = "Put a certificate that is valid there";
    let size = std::fs::metadata(path).ok().filter(|meta| meta.is_file() && meta.len() <= FILE_LIMIT);
    let Some(bytes) = size.and_then(|_| std::fs::read(path).ok()) else {
        return report.fault(name, format!("cannot read {shown}"), "Set the path of a certificate file");
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    let mut dates = Vec::new();
    for one in CertificateDer::pem_slice_iter(&bytes) {
        match one.ok().and_then(|der| validity(&der)) {
            Some(found) => dates.push(found),
            None => return report.fault(name, format!("{shown} holds a damaged certificate"), fix),
        }
    }
    // A chain: the first that ends and the last that begins decide. Trusted
    // ones: an old authority beside a good one does no harm.
    let decides = match used_as {
        Use::Chain => dates.iter().map(|d| d.0).max().zip(dates.iter().map(|d| d.1).min()),
        Use::Trusted => {
            let valid = dates.iter().filter(|(from, until)| *from <= now && now <= *until);
            valid.max_by_key(|d| d.1).or_else(|| dates.iter().max_by_key(|d| d.1)).copied()
        }
    };
    let Some((from, until)) = decides else {
        return report.fault(name, format!("{shown} holds no certificate"), fix);
    };
    let days = (until - now) / DAY;
    if until < now {
        report.fault(name, format!("{shown} ran out {} days ago", -days), fix);
    } else if from > now {
        report.fault(name, format!("{shown} is not valid yet"), "Check the clock of this computer, or the certificate");
    } else if days < SOON_DAYS {
        report.warning(name, format!("{shown} runs out in {days} days"), "Renew it");
    } else {
        report.ok(name, format!("{shown} is valid for {days} days"));
    }
}

/// One DER element: its tag, its content, and what follows it.
fn element(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let mut length = usize::from(first);
    if first >= 0x80 {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let bytes = rest.get(..count)?;
        length = bytes.iter().fold(0, |sum, byte| (sum << 8) | usize::from(*byte));
        rest = &rest[count..];
    }
    Some((tag, rest.get(..length)?, rest.get(length..)?))
}

/// `notBefore` and `notAfter` as seconds since 1970.
fn validity(der: &[u8]) -> Option<(i64, i64)> {
    let (_, certificate, _) = element(der)?;
    let (_, mut fields, _) = element(certificate)?;
    // The version is there only when it is not 1.
    if fields.first() == Some(&0xa0) {
        fields = element(fields)?.2;
    }
    // The number, the signature and the issuer come first.
    for _ in 0..3 {
        fields = element(fields)?.2;
    }
    let (_, validity, _) = element(fields)?;
    let (tag, from, rest) = element(validity)?;
    let (next, until, _) = element(rest)?;
    Some((moment(tag, from)?, moment(next, until)?))
}

/// UTCTime `YYMMDDHHMMSSZ` or GeneralizedTime `YYYYMMDDHHMMSSZ`.
fn moment(tag: u8, text: &[u8]) -> Option<i64> {
    let digits = text.strip_suffix(b"Z")?;
    let number = |from: usize, count: usize| {
        let part = digits.get(from..from + count)?;
        part.iter().try_fold(0_i64, |sum, b| b.is_ascii_digit().then(|| sum * 10 + i64::from(b - b'0')))
    };
    let (year, at) = match (tag, digits.len()) {
        (0x17, 12) => {
            let short = number(0, 2)?;
            (if short < 50 { 2000 + short } else { 1900 + short }, 2)
        }
        (0x18, 14) => (number(0, 4)?, 4),
        _ => return None,
    };
    let (month, day) = (number(at, 2)?, number(at + 2, 2)?);
    let time = number(at + 4, 2)? * 3600 + number(at + 6, 2)? * 60 + number(at + 8, 2)?;
    // Days since 1970 of a date of the Gregorian calendar.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some(days * DAY + time)
}
