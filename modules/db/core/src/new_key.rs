//! UUID keys of new rows (version 7). The core makes them, so every database
//! gets the same keys: 48 bits of the time in milliseconds, then random bits.
//! The keys of one call rise, in the same millisecond too.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::datum::Datum;
use crate::driver::Fault;
use crate::op::Slot;

/// `count` new UUIDs of version 7, lower case, each greater than the one before.
/// The time is read once and random bytes are asked for once, whatever the count.
///
/// # Errors
/// The system gives no random bytes.
pub fn uuid7(count: usize) -> Result<Vec<Arc<str>>, Fault> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    // Ten bytes for the first key, four for each step to the next one.
    let mut bytes = vec![0_u8; 10 + 4 * (count - 1)];
    getrandom::fill(&mut bytes).map_err(|_| Fault::Broken("no random bytes for a new UUID".into()))?;
    let (start, steps) = bytes.split_at(10);
    let mut wide = [0_u8; 16];
    wide[6..].copy_from_slice(start);
    // The 74 random bits of a key, as one number. Its top bit starts clear, so
    // the steps cannot run over into the version.
    let mut number = u128::from_be_bytes(wide) & ((1 << 73) - 1);
    let mut out = Vec::with_capacity(count);
    out.push(written(millis, number)?);
    for step in steps.as_chunks::<4>().0 {
        number += 1 + u128::from(u32::from_be_bytes(*step));
        out.push(written(millis, number)?);
    }
    Ok(out)
}

/// The text of one key: time, version 7, 12 random bits, variant, 62 random bits.
fn written(millis: u128, random: u128) -> Result<Arc<str>, Fault> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let value = ((millis & 0xffff_ffff_ffff) << 80)
        | (0x7 << 76)
        | (((random >> 62) & 0xfff) << 64)
        | (0b10 << 62)
        | (random & ((1 << 62) - 1));
    let mut text = [b'-'; 36];
    let mut at = 0;
    for place in 0..32 {
        if matches!(at, 8 | 13 | 18 | 23) {
            at += 1;
        }
        text[at] = HEX[((value >> (124 - 4 * place)) & 0xf) as usize];
        at += 1;
    }
    std::str::from_utf8(&text)
        .map(Arc::from)
        .map_err(|_| Fault::Broken("a new UUID is not text".into()))
}

/// The keys of the rows of one add. A key that the code gives stays; each empty
/// one is made. `like` is the list of the rows when the add has many; without it
/// there is one row.
pub(crate) fn fill(slots: &[Datum], given: Option<Slot>, like: Option<Slot>) -> Result<Datum, Fault> {
    let given = given.and_then(|slot| slots.get(usize::from(slot.0)));
    let Some(like) = like else {
        return match given {
            Some(value) if !value.is_null() => Ok(value.clone()),
            _ => Ok(uuid7(1)?.pop().map_or(Datum::Null, Datum::Text)),
        };
    };
    let rows = match slots.get(usize::from(like.0)) {
        Some(Datum::List(items)) => items.len(),
        Some(Datum::Null) | None => 0,
        Some(_) => return Err(Fault::Broken("a bulk write reads a value that is not a list".into())),
    };
    let given = match given {
        Some(Datum::List(items)) if items.len() == rows => Some(items),
        Some(_) => return Err(Fault::Broken("the keys of a bulk write do not fit its rows".into())),
        None => None,
    };
    let empty = given.map_or(rows, |items| items.iter().filter(|item| item.is_null()).count());
    let mut made = uuid7(empty)?.into_iter().map(Datum::Text);
    let keys: Vec<Datum> = (0..rows)
        .map(|row| match given.and_then(|items| items.get(row)) {
            Some(value) if !value.is_null() => value.clone(),
            _ => made.next().unwrap_or(Datum::Null),
        })
        .collect();
    Ok(Datum::List(keys.into()))
}
