//! An answer as bytes for the shared server, and back. What cannot be read
//! again is a miss, never a guess.

use std::sync::Arc;

use crate::datum::Datum;
use crate::reply::Out;

/// The deepest list inside a list.
const DEEPEST: u8 = 32;

pub(super) fn write(out: &Out, into: &mut Vec<u8>) {
    match out {
        Out::Json(bytes) => {
            into.push(0);
            into.extend_from_slice(bytes);
        }
        Out::Cells(value) => {
            into.push(1);
            crate::cache::key::datum(into, value);
        }
    }
}

/// The bytes of [`write`], or None when they are not such bytes.
pub(super) fn read(bytes: &[u8]) -> Option<Out> {
    let (&kind, mut rest) = bytes.split_first()?;
    match kind {
        0 => Some(Out::Json(rest.to_vec())),
        1 => {
            let value = datum(&mut rest, 0)?;
            rest.is_empty().then_some(Out::Cells(value))
        }
        _ => None,
    }
}

fn take<'a>(from: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (found, rest) = from.split_at_checked(length)?;
    *from = rest;
    Some(found)
}

fn eight(from: &mut &[u8]) -> Option<[u8; 8]> {
    take(from, 8)?.try_into().ok()
}

fn sized<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::try_from(u64::from_le_bytes(eight(from)?)).ok()?;
    take(from, length)
}

/// The tags of [`crate::cache::key::datum`].
fn datum(from: &mut &[u8], depth: u8) -> Option<Datum> {
    Some(match take(from, 1)?[0] {
        0 => Datum::Null,
        1 => Datum::Bool(take(from, 1)?[0] != 0),
        2 => Datum::Int(i64::from_le_bytes(eight(from)?)),
        3 => Datum::Float(f64::from_bits(u64::from_le_bytes(eight(from)?))),
        4 => Datum::Text(Arc::from(std::str::from_utf8(sized(from)?).ok()?)),
        5 => Datum::Bytes(Arc::from(sized(from)?)),
        6 => Datum::Time(i64::from_le_bytes(eight(from)?)),
        8 => Datum::Duration(i64::from_le_bytes(eight(from)?)),
        7 if depth < DEEPEST => {
            let count = u64::from_le_bytes(eight(from)?);
            // Each item is at least one byte.
            if count > from.len() as u64 {
                return None;
            }
            let items: Option<Vec<Datum>> = (0..count).map(|_| datum(from, depth + 1)).collect();
            Datum::List(items?.into())
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_comes_back_and_a_broken_one_is_a_miss() {
        let value = Datum::List(
            vec![Datum::Null, Datum::Bool(true), Datum::Int(-3), Datum::Text("a".into()), Datum::Time(9), Datum::Duration(-9)].into(),
        );
        for out in [Out::Cells(value), Out::Json(b"{}".to_vec())] {
            let mut bytes = Vec::new();
            write(&out, &mut bytes);
            assert_eq!(read(&bytes), Some(out));
            if bytes[0] == 1 {
                assert_eq!(read(&bytes[..bytes.len() - 1]), None);
            }
        }
        assert_eq!(read(&[1, 7, 255, 255, 255, 255, 255, 255, 255, 255]), None);
        assert_eq!(read(&[]), None);
    }
}
