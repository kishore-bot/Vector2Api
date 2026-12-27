//! One `Range` of a `GET` (RFC 9110, section 14). Several ranges, another unit and
//! bad syntax are ignored, as the RFC allows: the whole file is sent.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Range {
    Whole,
    /// The first byte and the number of bytes.
    Part(u64, u64),
    /// The range starts after the end: 416.
    Outside,
}

pub(crate) fn of(header: Option<&str>, size: u64) -> Range {
    let Some(spec) = header.and_then(|header| header.trim().strip_prefix("bytes=")) else {
        return Range::Whole;
    };
    let Some((first, last)) = spec.split_once('-') else { return Range::Whole };
    let (first, last) = (first.trim(), last.trim());
    let number = |text: &str| -> Option<u64> {
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        // A number too large for 64 bits is past the end of any file.
        digits.then(|| text.parse().unwrap_or(u64::MAX))
    };
    if first.is_empty() {
        return match number(last) {
            Some(0) => Range::Outside,
            Some(_) if size == 0 => Range::Outside,
            Some(length) => Range::Part(size.saturating_sub(length), length.min(size)),
            None => Range::Whole,
        };
    }
    let Some(start) = number(first) else { return Range::Whole };
    let end = if last.is_empty() {
        u64::MAX
    } else {
        match number(last) {
            Some(end) if end >= start => end,
            _ => return Range::Whole,
        }
    };
    if start >= size {
        return Range::Outside;
    }
    Range::Part(start, end.min(size - 1) - start + 1)
}
