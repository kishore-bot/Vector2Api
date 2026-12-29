//! The small part of CBOR (RFC 8949) that passkeys use: numbers, bytes, text,
//! lists and maps with their length written first.

const DEPTH: u8 = 4;
const ITEMS: u64 = 64;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Item<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    Text(&'a str),
    List(Vec<Item<'a>>),
    Map(Vec<(Item<'a>, Item<'a>)>),
}

impl<'a> Item<'a> {
    /// The value of a map under a number.
    pub(crate) fn label(&self, label: i64) -> Option<&Item<'a>> {
        match self {
            Item::Map(pairs) => pairs.iter().find(|(k, _)| *k == Item::Int(label)).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value of a map under a text.
    pub(crate) fn name(&self, name: &str) -> Option<&Item<'a>> {
        match self {
            Item::Map(pairs) => {
                pairs.iter().find(|(k, _)| matches!(k, Item::Text(t) if *t == name)).map(|(_, v)| v)
            }
            _ => None,
        }
    }
}

/// The value at the start of `data`, and what follows it. `None` for anything else.
pub(crate) fn decode(data: &[u8]) -> Option<(Item<'_>, &[u8])> {
    item(data, 0)
}

fn item(data: &[u8], depth: u8) -> Option<(Item<'_>, &[u8])> {
    if depth > DEPTH {
        return None;
    }
    let (&first, mut rest) = data.split_first()?;
    let (kind, mut extra) = (first >> 5, u64::from(first & 0x1f));
    if extra >= 24 {
        if extra > 27 {
            return None;
        }
        let (head, after) = rest.split_at_checked(1 << (extra - 24))?;
        extra = head.iter().fold(0, |all, byte| (all << 8) | u64::from(*byte));
        rest = after;
    }
    match kind {
        0 => Some((Item::Int(i64::try_from(extra).ok()?), rest)),
        1 => Some((Item::Int(-1 - i64::try_from(extra).ok()?), rest)),
        2 | 3 => {
            let (bytes, after) = rest.split_at_checked(usize::try_from(extra).ok()?)?;
            let found = match kind {
                2 => Item::Bytes(bytes),
                _ => Item::Text(std::str::from_utf8(bytes).ok()?),
            };
            Some((found, after))
        }
        4 if extra <= ITEMS => {
            let mut items = Vec::new();
            for _ in 0..extra {
                let (next, after) = item(rest, depth + 1)?;
                items.push(next);
                rest = after;
            }
            Some((Item::List(items), rest))
        }
        5 if extra <= ITEMS => {
            let mut pairs: Vec<(Item<'_>, Item<'_>)> = Vec::new();
            for _ in 0..extra {
                let (key, after) = item(rest, depth + 1)?;
                let (value, after) = item(after, depth + 1)?;
                if !matches!(key, Item::Int(_) | Item::Text(_)) || pairs.iter().any(|(k, _)| *k == key) {
                    return None;
                }
                pairs.push((key, value));
                rest = after;
            }
            Some((Item::Map(pairs), rest))
        }
        _ => None,
    }
}
