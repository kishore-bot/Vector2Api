//! The order of rows by their keys: the rows of a read come back in any order, so
//! they are put in the order of the keys that the call gave (or that were made).

use std::collections::HashMap;

use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;

/// A key that can be compared exactly: a number, a text or a time.
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum KeyOf {
    Int(i64),
    Text(Box<str>),
    Time(i64),
}

impl KeyOf {
    /// # Errors
    /// The value cannot be a key.
    pub fn of(datum: &Datum, kind: Kind) -> Result<Self, Fault> {
        match datum {
            Datum::Int(number) | Datum::Duration(number) => Ok(Self::Int(*number)),
            // The server pads a decimal with zeros; the value of the caller may not.
            Datum::Text(text) if kind == Kind::Decimal && text.contains('.') => {
                Ok(Self::Text(text.trim_end_matches('0').trim_end_matches('.').into()))
            }
            Datum::Text(text) => Ok(Self::Text(text.as_ref().into())),
            Datum::Time(micros) => Ok(Self::Time(*micros)),
            _ => Err(Fault::Broken("a key is neither a number, a text nor a time".into())),
        }
    }
}

/// The indexes of `rows` in the order of `keys`. A row whose key is not in `keys`
/// goes last. `kind` is the kind of the key column, `key_at` gives the key of a row.
///
/// # Errors
/// A key has a kind that cannot be a key.
pub fn order(
    keys: &[Datum],
    rows: usize,
    kind: Kind,
    key_at: impl Fn(usize) -> Result<Datum, Fault>,
) -> Result<Vec<usize>, Fault> {
    let mut position = HashMap::with_capacity(keys.len());
    for (index, key) in keys.iter().enumerate() {
        position.entry(KeyOf::of(key, kind)?).or_insert(index);
    }
    let mut placed = Vec::with_capacity(rows);
    for row in 0..rows {
        let rank = position.get(&KeyOf::of(&key_at(row)?, kind)?).copied().unwrap_or(usize::MAX);
        placed.push((rank, row));
    }
    // A stable sort keeps the rows that have no key in the order they came.
    placed.sort_by_key(|(rank, _)| *rank);
    Ok(placed.into_iter().map(|(_, row)| row).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_follow_the_order_of_the_keys() {
        let keys = vec![Datum::Int(7), Datum::Int(3), Datum::Int(5)];
        let rows = [Datum::Int(3), Datum::Int(5), Datum::Int(7)];
        let order = order(&keys, rows.len(), Kind::Int, |row| Ok(rows[row].clone())).unwrap();
        assert_eq!(order, vec![2, 0, 1]);
    }

    #[test]
    fn text_keys_are_compared_as_text() {
        let keys = vec![Datum::Text("b".into()), Datum::Text("a".into())];
        let rows = [Datum::Text("a".into()), Datum::Text("b".into()), Datum::Text("z".into())];
        let order = order(&keys, rows.len(), Kind::Text, |row| Ok(rows[row].clone())).unwrap();
        assert_eq!(order, vec![1, 0, 2]);
    }

    #[test]
    fn a_decimal_key_matches_without_its_zeros() {
        let keys = [Datum::Text("2".into()), Datum::Text("1.5".into())];
        let rows = [Datum::Text("1.5000000000".into()), Datum::Text("2.0000000000".into())];
        let order = order(&keys, rows.len(), Kind::Decimal, |row| Ok(rows[row].clone())).unwrap();
        assert_eq!(order, vec![1, 0]);
    }
}
