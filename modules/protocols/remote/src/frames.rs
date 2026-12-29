//! The items of a flow on the wire: one byte for the kind, four for the length,
//! then the payload. The end and an error are frames of their own, so a stream
//! that stops without one of them was cut, and is never read as the end.

use bytes::{BufMut as _, Bytes, BytesMut};

const ITEM: u8 = 1;
const END: u8 = 2;
const ERROR: u8 = 3;
const HEAD: usize = 5;

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// The JSON of one item.
    Item(Bytes),
    End,
    /// `CODE module:Class`, a new line, then the message.
    Error(Bytes),
}

fn frame(kind: u8, payload: &[u8]) -> Bytes {
    let mut out = BytesMut::with_capacity(HEAD + payload.len());
    out.put_u8(kind);
    // What is longer than `max_message` never gets here.
    out.put_u32(u32::try_from(payload.len()).unwrap_or(u32::MAX));
    out.put_slice(payload);
    out.freeze()
}

pub fn item(json: &[u8]) -> Bytes {
    frame(ITEM, json)
}

pub fn end() -> Bytes {
    frame(END, &[])
}

pub fn error(kind: &str, message: &str) -> Bytes {
    frame(ERROR, format!("{kind}\n{message}").as_bytes())
}

/// Puts frames together from the pieces that arrive.
#[derive(Default)]
pub struct Frames {
    buffer: BytesMut,
}

impl Frames {
    pub fn push(&mut self, piece: &[u8]) {
        self.buffer.extend_from_slice(piece);
    }

    /// The next whole frame. None: more must arrive. A length above `most` is
    /// refused before a byte of it is kept for it.
    pub fn next(&mut self, most: usize) -> Result<Option<Frame>, &'static str> {
        let Some(head) = self.buffer.first_chunk::<HEAD>() else {
            return Ok(None);
        };
        let kind = head[0];
        let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if !matches!(kind, ITEM | END | ERROR) || (kind == END && length != 0) {
            return Err("it sent what is no flow");
        }
        if length > most {
            return Err("an item is larger than [remote] max_message");
        }
        if self.buffer.len() < HEAD + length {
            return Ok(None);
        }
        let mut whole = self.buffer.split_to(HEAD + length).freeze();
        let payload = whole.split_off(HEAD);
        Ok(Some(match kind {
            ITEM => Frame::Item(payload),
            END => Frame::End,
            _ => Frame::Error(payload),
        }))
    }
}
