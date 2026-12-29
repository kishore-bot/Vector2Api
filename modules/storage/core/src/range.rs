//! Part of a file, for video and resumed downloads. A range is `(start, end)` in
//! bytes, with `end` excluded, as in a Python slice. `TO_END` reads to the end.

use v2_sdk::Error;

use crate::error::invalid;

/// The part of a file to read. `None` is the whole file.
pub type Range = Option<(u64, u64)>;

/// An `end` that means: to the end of the file.
pub const TO_END: u64 = u64::MAX;

/// The range that a call asked for. A missing start is 0, a missing end is the end.
pub fn from_parts(start: Option<i64>, end: Option<i64>) -> Result<Range, Error> {
    if start.is_none() && end.is_none() {
        return Ok(None);
    }
    let bad = || invalid("a range needs start and end of 0 or more, with end above start");
    let start = u64::try_from(start.unwrap_or(0)).map_err(|_| bad())?;
    let end = match end {
        Some(end) => u64::try_from(end).map_err(|_| bad())?,
        None => TO_END,
    };
    if end <= start {
        return Err(bad());
    }
    Ok(Some((start, end)))
}

/// The value of a `Range` header, which counts the last byte in.
pub fn header((start, end): (u64, u64)) -> String {
    if end == TO_END { format!("bytes={start}-") } else { format!("bytes={start}-{}", end - 1) }
}

/// The range starts at or after the end of the file, which every provider refuses.
pub fn past_end() -> Error {
    invalid("the range starts after the end of the file")
}

/// `(offset, length)` of a range in a file of `size` bytes. An end past the file
/// stops at the file's end, as providers do.
pub fn slice(range: Range, size: u64) -> Result<(u64, u64), Error> {
    match range {
        None => Ok((0, size)),
        Some((start, end)) if start < size => Ok((start, end.min(size) - start)),
        Some(_) => Err(past_end()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_excludes_its_end() {
        assert_eq!(header((0, 10)), "bytes=0-9");
        assert_eq!(header((5, TO_END)), "bytes=5-");
        assert_eq!(slice(Some((5, 100)), 10).unwrap(), (5, 5));
        assert!(slice(Some((10, TO_END)), 10).is_err());
        assert!(from_parts(Some(3), Some(3)).is_err());
        assert_eq!(from_parts(None, Some(4)).unwrap(), Some((0, 4)));
    }
}
