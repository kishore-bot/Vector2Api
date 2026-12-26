//! The limits and checks of 1.0.0.

use v2_sdk::Error;

use crate::errors::invalid;

pub(crate) const TEXT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_CHUNKS: usize = 128;
pub(crate) const CHUNK_BYTES: usize = 16 * 1024;
pub(crate) const MAX_TOP_K: i64 = 100;
pub(crate) const MAX_CONTEXT_BYTES: i64 = 64 * 1024;
/// The largest `max_input` of the gateway.
pub(crate) const MAX_INPUT: usize = 262_144;
/// Bytes of a model call around the texts: roles and the JSON of the quoting.
const ENVELOPE: usize = 256;
pub(crate) const MAX_ID_BYTES: usize = 128;
pub(crate) const MAX_INSTRUCT: usize = 4096;
/// The most documents of one source that `rag.text/1` reads.
pub(crate) const MAX_SOURCE_DOCUMENTS: usize = 1024;

/// Text that is not empty, within `most` bytes, and that PostgreSQL can hold.
pub(crate) fn text<'a>(value: &'a str, most: usize, what: &str) -> Result<&'a str, Error> {
    if value.is_empty() || value.len() > most || value.contains('\0') {
        return Err(invalid(format!("Supply a {what} of 1 to {most} bytes without a zero byte.")));
    }
    Ok(value)
}

pub(crate) fn source_id(value: &str) -> bool {
    let first = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && first(bytes[0])
        && bytes[1..].iter().all(|&byte| first(byte) || byte == b'_' || byte == b'-')
}

pub(crate) fn version(value: i64) -> Result<i64, Error> {
    if value < 1 {
        return Err(invalid("Supply a positive signed 64-bit RAG version."));
    }
    Ok(value)
}

/// `YYYY-MM-DD` of a real day.
pub(crate) fn date(value: &str) -> Result<&str, Error> {
    let wrong = || invalid("Supply a date as YYYY-MM-DD.");
    let bytes = value.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(at, byte)| if at == 4 || at == 7 { *byte == b'-' } else { byte.is_ascii_digit() });
    if !shaped {
        return Err(wrong());
    }
    let number = |from: usize, to: usize| value[from..to].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(0, 4), number(5, 7), number(8, 10));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if year == 0 || !(1..=days).contains(&day) {
        return Err(wrong());
    }
    Ok(value)
}

pub(crate) fn top_k(value: i64) -> Result<i64, Error> {
    if !(1..=MAX_TOP_K).contains(&value) {
        return Err(invalid("Set RAG top_k from 1 to 100."));
    }
    Ok(value)
}

pub(crate) fn min_score(value: f64) -> Result<f64, Error> {
    if !(-1.0..=1.0).contains(&value) {
        return Err(invalid("Set the minimum cosine similarity from -1 to 1."));
    }
    Ok(value)
}

pub(crate) fn budget(value: i64) -> Result<usize, Error> {
    if !(1..=MAX_CONTEXT_BYTES).contains(&value) {
        return Err(invalid("Set the RAG context token budget from 1 to 65536."));
    }
    Ok(value as usize)
}

/// The bytes left for documents, after `used` bytes of instruction and question.
pub(crate) fn room(max_input: usize, used: usize) -> Result<usize, Error> {
    max_input
        .checked_sub(used + ENVELOPE)
        .filter(|room| *room > 0)
        .ok_or_else(|| invalid("The question is too long for the model's context limit."))
}

/// A limit of `rag.text/1` that the caller gives.
pub(crate) fn text_limit(value: i64) -> Result<usize, Error> {
    usize::try_from(value)
        .ok()
        .filter(|value| (1..=MAX_INPUT).contains(value))
        .ok_or_else(|| invalid("Set the limit of the source text from 1 to 262144 bytes."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_dates_and_numbers_are_checked() {
        assert!(source_id("manuals-2_a"));
        for wrong in ["", "-a", "A", "a b", &"a".repeat(65)] {
            assert!(!source_id(wrong), "{wrong}");
        }
        assert!(date("2028-02-29").is_ok());
        for wrong in ["2027-02-29", "2027-13-01", "2027-1-01", "0000-01-01", "2027-01-01x", "20é7-01-0"] {
            assert!(date(wrong).is_err(), "{wrong}");
        }
        assert!(text("a\0b", 8, "x").is_err());
        assert!(text("é", 1, "x").is_err());
        assert!(version(0).is_err());
        assert!(min_score(f64::NAN).is_err());
        assert!(top_k(101).is_err());
        assert!(budget(65_537).is_err());
        assert_eq!(room(8192, 1000).unwrap(), 6936);
        assert!(room(512, 256).is_err());
        assert!(text_limit(262_145).is_err());
    }
}
