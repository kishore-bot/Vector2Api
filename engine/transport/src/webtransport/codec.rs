//! The bytes of a WebTransport session: the start of a stream, the messages on it
//! and the capsule that closes the session.

use bytes::{Buf, BufMut, Bytes, BytesMut};

use crate::live::{INVALID, TOO_BIG};

/// The type of a bidirectional stream of WebTransport.
const BIDI_STREAM: u64 = 0x41;
/// `CLOSE_WEBTRANSPORT_SESSION`.
const CLOSE_SESSION: u64 = 0x2843;
/// The bit of the length that says the message is binary.
const BINARY: u32 = 1 << 31;
/// The most bytes of a capsule of the client that are read.
pub(super) const MOST_CAPSULE: usize = 2048;

/// A number of QUIC (RFC 9000), when all of it is there. Gives it and its bytes.
fn varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    let size = 1usize << (first >> 6);
    let rest = bytes.get(1..size)?;
    let value = rest.iter().fold(u64::from(first & 0x3f), |value, byte| (value << 8) | u64::from(*byte));
    Some((value, size))
}

/// The start of the stream: its type and the session. None: not all there yet.
/// `Some(false)`: this is no stream of the session.
pub(super) fn opened(buffer: &mut BytesMut, session: u64) -> Option<bool> {
    let (kind, first) = varint(buffer)?;
    let (of, second) = varint(&buffer[first..])?;
    buffer.advance(first + second);
    Some(kind == BIDI_STREAM && of == session)
}

/// The next message of the buffer, `(body, text)`. `Ok(None)`: not all there yet.
/// `Err`: the close code, for a message larger than `most` (known before its body
/// is read) or a text that is not UTF-8.
pub(super) fn message(buffer: &mut BytesMut, most: usize) -> Result<Option<(Bytes, bool)>, u16> {
    let Some(head) = buffer.first_chunk::<4>() else {
        return Ok(None);
    };
    let head = u32::from_be_bytes(*head);
    let size = (head & !BINARY) as usize;
    if size > most {
        return Err(TOO_BIG);
    }
    if buffer.len() < 4 + size {
        return Ok(None);
    }
    buffer.advance(4);
    let body = buffer.split_to(size).freeze();
    let text = head & BINARY == 0;
    if text && std::str::from_utf8(&body).is_err() {
        return Err(INVALID);
    }
    Ok(Some((body, text)))
}

/// The four bytes in front of a message to the client.
pub(super) fn head(size: usize, text: bool) -> [u8; 4] {
    let size = u32::try_from(size).unwrap_or(!BINARY) & !BINARY;
    (if text { size } else { size | BINARY }).to_be_bytes()
}

/// The capsule that ends the session with a code and a reason.
pub(super) fn close_capsule(code: u16, reason: &str) -> Bytes {
    let size = 4 + reason.len();
    let mut capsule = BytesMut::with_capacity(size + 4);
    // Two bytes: the prefix 01.
    capsule.put_u16(0x4000 | CLOSE_SESSION as u16);
    capsule.put_u16(0x4000 | size.min(0x3fff) as u16);
    capsule.put_u32(u32::from(code));
    capsule.put_slice(reason.as_bytes());
    capsule.freeze()
}

/// Reads the capsules of the client. True: it closes the session. Other
/// capsules are passed over.
pub(super) fn closes(buffer: &mut BytesMut) -> bool {
    loop {
        let Some((kind, first)) = varint(buffer) else {
            return false;
        };
        let Some((size, second)) = varint(&buffer[first..]) else {
            return false;
        };
        if kind == CLOSE_SESSION {
            return true;
        }
        let whole = usize::try_from(size).ok().and_then(|size| size.checked_add(first + second));
        match whole.filter(|whole| *whole <= buffer.len()) {
            Some(whole) => buffer.advance(whole),
            None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_of_the_session_starts_with_its_type_and_number() {
        let mut buffer = BytesMut::from(&[0x40, 0x41][..]);
        assert_eq!(opened(&mut buffer, 4), None);
        buffer.put_u8(4);
        assert_eq!(opened(&mut buffer, 4), Some(true));
        let mut other = BytesMut::from(&[0x40, 0x41, 8][..]);
        assert_eq!(opened(&mut other, 4), Some(false));
    }

    #[test]
    fn messages_are_cut_by_their_length_and_kind() {
        let mut buffer = BytesMut::from(&head(2, true)[..]);
        buffer.put_slice(b"a");
        assert_eq!(message(&mut buffer, 8), Ok(None));
        buffer.put_slice(b"b");
        buffer.put_slice(&head(1, false));
        buffer.put_slice(b"c");
        assert_eq!(message(&mut buffer, 8), Ok(Some((Bytes::from_static(b"ab"), true))));
        assert_eq!(message(&mut buffer, 8), Ok(Some((Bytes::from_static(b"c"), false))));
        buffer.put_slice(&head(9, true));
        assert_eq!(message(&mut buffer, 8), Err(TOO_BIG));
        let mut wrong = BytesMut::from(&head(1, true)[..]);
        wrong.put_u8(0xff);
        assert_eq!(message(&mut wrong, 8), Err(INVALID));
    }

    #[test]
    fn a_close_capsule_is_found_after_others() {
        let mut buffer = BytesMut::from(&[0x17, 1, 0][..]);
        assert!(!closes(&mut buffer));
        buffer.put_slice(&close_capsule(4001, "x"));
        assert!(closes(&mut buffer));
        assert_eq!(&close_capsule(1000, "")[..], [0x68, 0x43, 0x40, 4, 0, 0, 3, 232]);
    }
}
