//! A page of rows that Rust answers alone, without Python:
//! `query(Order).where(Order.tenant == Caller.tenant).newest().page(20)`.
//!
//! Python writes every statement once, at startup. A request only picks one,
//! binds its values and writes the rows as JSON straight from the bytes that
//! PostgreSQL sent.
//!
//! The cursor holds the sort values of the last row, so the next page starts
//! after it, also when rows were added in between. It is base64url of
//! `length:text` for each value. It says nothing that the client could not see
//! already, and a changed one can only move the start of the page: the
//! conditions, the tenant among them, are always part of the statement.

use std::fmt::Write as _;

use v2_core::schema::{Place, Problem};
use v2_core::{Type, Value, json};

use crate::{Error, Param, Pool};

/// Positions of the limit and the cursor among the query arguments. The
/// filters come after them, in their order.
pub const LIMIT: usize = 0;
pub const CURSOR: usize = 1;

/// A value of the conditions that never changes.
#[derive(Debug, Clone)]
pub enum Fixed {
    Value(Param),
    /// The tenant of the caller.
    Tenant,
}

#[derive(Debug)]
pub struct Page {
    /// One statement for each way of asking: bit `i` is set when filter `i` was
    /// sent, the bit after the filters when a cursor was sent.
    statements: Vec<Box<str>>,
    fixed: Vec<Fixed>,
    filters: usize,
    /// Rows when the client does not say.
    size: i64,
    /// The shown columns come first in a row: their JSON keys and types.
    keys: Vec<Box<[u8]>>,
    types: Vec<Type>,
    /// The columns of the cursor, as places in the row, and their types.
    cursor: Vec<(usize, Type)>,
}

/// A request that has been checked, ready for the database.
#[derive(Debug, Clone)]
pub struct Prepared {
    statement: usize,
    params: Vec<Param>,
    limit: usize,
}

impl Page {
    /// # Errors
    /// When the parts do not fit together. That is a bug in the caller.
    pub fn new(
        statements: Vec<Box<str>>,
        fixed: Vec<Fixed>,
        filters: usize,
        size: i64,
        shown: Vec<(&str, Type)>,
        cursor: Vec<(usize, Type)>,
    ) -> Result<Self, String> {
        if filters > 8 || statements.len() != 1 << (filters + 1) {
            return Err(format!(
                "{} statements for {filters} filters",
                statements.len()
            ));
        }
        if size < 1 || cursor.is_empty() {
            return Err("a page needs a size and a sort".into());
        }
        let (keys, types) = shown
            .into_iter()
            .map(|(name, ty)| {
                let mut key = Vec::new();
                json::write_str(&mut key, name);
                key.push(b':');
                (key.into_boxed_slice(), ty)
            })
            .unzip();
        Ok(Self {
            statements,
            fixed,
            filters,
            size,
            keys,
            types,
            cursor,
        })
    }

    /// Picks the statement and its values. `args` are the checked query
    /// arguments, with `Null` for one that was not sent.
    ///
    /// # Errors
    /// A cursor that this page did not make.
    pub fn prepare(&self, tenant: Option<&str>, args: &[Value]) -> Result<Prepared, Problem> {
        let mut params = Vec::with_capacity(self.fixed.len() + self.filters + 3);
        for fixed in &self.fixed {
            params.push(match (fixed, tenant) {
                (Fixed::Value(param), _) => param.clone(),
                (Fixed::Tenant, Some(tenant)) if !tenant.is_empty() => {
                    Param::One(Value::Text(tenant.into()))
                }
                // Fails closed: `= NULL` is true for no row. An empty tenant
                // is none, as for a row route, so it never reads rows whose
                // tenant was left empty.
                (Fixed::Tenant, _) => Param::One(Value::Null),
            });
        }
        let mut statement = 0;
        for i in 0..self.filters {
            match args.get(2 + i) {
                None | Some(Value::Null) => {}
                Some(value) => {
                    statement |= 1 << i;
                    params.push(Param::One(value.clone()));
                }
            }
        }
        if let Some(Value::Text(cursor)) = args.get(CURSOR) {
            statement |= 1 << self.filters;
            params.extend(self.read_cursor(cursor)?.into_iter().map(Param::One));
        }
        let limit = match args.get(LIMIT) {
            Some(Value::Int(n)) => *n,
            _ => self.size,
        };
        // One more row says whether there is a next page.
        params.push(Param::One(Value::Int(limit.saturating_add(1))));
        Ok(Prepared {
            statement,
            params,
            limit: usize::try_from(limit).unwrap_or(0),
        })
    }

    /// The answer, `{"rows":[...],"next_cursor":...}`.
    ///
    /// # Errors
    /// From the database, or a row that does not fit its types.
    pub async fn run(&self, pool: &Pool, prepared: Prepared) -> Result<Vec<u8>, Error> {
        let sql = &self.statements[prepared.statement];
        let rows = pool.query(sql, &prepared.params).await?;
        v2_core::profile::checkpoint(v2_core::profile::Checkpoint::DatabasePage);
        let shown = rows.len().min(prepared.limit);
        let mut out = Vec::with_capacity(64 + 64 * shown);
        out.extend_from_slice(b"{\"rows\":[");
        for row in 0..shown {
            if row > 0 {
                out.push(b',');
            }
            out.push(b'{');
            for (column, (key, ty)) in self.keys.iter().zip(&self.types).enumerate() {
                if column > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(key);
                rows.write_json(row, column, ty, &mut out)?;
            }
            out.push(b'}');
        }
        out.extend_from_slice(b"],\"next_cursor\":");
        if rows.len() > shown && shown > 0 {
            let mut text = String::new();
            for (column, _) in &self.cursor {
                let value = rows.get(shown - 1, *column)?;
                let one = match &value {
                    Value::Int(n) => n.to_string(),
                    Value::Float(n) => ryu::Buffer::new().format_finite(*n).to_owned(),
                    Value::Bool(flag) => flag.to_string(),
                    Value::Text(text) => text.to_string(),
                    Value::Null => {
                        return Err(Error::Column {
                            name: rows.columns().nth(*column).map_or("?", |c| c.0).into(),
                            message: "is NULL, but a page cannot sort by it".into(),
                        });
                    }
                };
                let _ = write!(text, "{}:{one}", one.len());
            }
            out.push(b'"');
            encode(text.as_bytes(), &mut out);
            out.push(b'"');
        } else {
            out.extend_from_slice(b"null");
        }
        out.push(b'}');
        Ok(out)
    }

    fn read_cursor(&self, cursor: &str) -> Result<Vec<Value>, Problem> {
        let wrong = || Problem {
            place: Place::Query,
            field: "cursor".into(),
            message: "is not a cursor of this list. Use next_cursor as it came".into(),
        };
        let bytes = decode(cursor).ok_or_else(wrong)?;
        let mut rest = std::str::from_utf8(&bytes).map_err(|_| wrong())?;
        let mut values = Vec::with_capacity(self.cursor.len());
        for (_, ty) in &self.cursor {
            let (len, after) = rest.split_once(':').ok_or_else(wrong)?;
            if len.is_empty() || len.len() > 1 && len.starts_with('0') {
                return Err(wrong());
            }
            let len: usize = len.parse().map_err(|_| wrong())?;
            let text = after.get(..len).ok_or_else(wrong)?;
            values.push(ty.parse_text(text).map_err(|_| wrong())?);
            rest = &after[len..];
        }
        if rest.is_empty() {
            Ok(values)
        } else {
            Err(wrong())
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url without padding.
fn encode(bytes: &[u8], out: &mut Vec<u8>) {
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]);
        }
    }
}

/// Only the one text that `encode` makes, so that a cursor cannot be written in
/// two ways.
fn decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 2);
    for chunk in text.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            let digit = ALPHABET.iter().position(|a| a == c)?;
            n |= (digit as u32) << (18 - 6 * i);
        }
        let len = chunk.len() - 1;
        // Bits after the last byte must be 0.
        if n & ((1 << (24 - 8 * len)) - 1) != 0 {
            return None;
        }
        out.extend((0..len).map(|i| (n >> (16 - 8 * i)) as u8));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(cursor: Vec<(usize, Type)>, filters: usize) -> Page {
        let statements = (0..1 << (filters + 1))
            .map(|i| i.to_string().into())
            .collect();
        let fixed = vec![Fixed::Tenant, Fixed::Value(Param::One(Value::Int(7)))];
        Page::new(
            statements,
            fixed,
            filters,
            20,
            vec![("id", Type::INT)],
            cursor,
        )
        .unwrap()
    }

    fn cursor_of(text: &str) -> String {
        let mut out = Vec::new();
        encode(text.as_bytes(), &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn base64url_both_ways() {
        for text in [
            "",
            "f",
            "fo",
            "foo",
            "foob",
            "fooba",
            "foobar",
            "\u{ff}\u{fe}?>",
        ] {
            let encoded = cursor_of(text);
            assert!(!encoded.contains(['=', '+', '/']));
            assert_eq!(decode(&encoded).unwrap(), text.as_bytes());
        }
        assert_eq!(cursor_of("1:3"), "MToz");
        assert_eq!(cursor_of("2:15"), "MjoxNQ");
        // The same bytes with other bits at the end, padding, a wrong length.
        for wrong in ["MjoxNR", "MjoxNQ==", "M", "MjoxN!", "Mjox\u{e9}"] {
            assert_eq!(decode(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_statement_and_its_values() {
        let page = page(vec![(0, Type::INT)], 2);
        let args = [
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Text("x".into()),
        ];
        let prepared = page.prepare(Some("blue"), &args).unwrap();
        assert_eq!(prepared.statement, 0b10);
        assert_eq!(prepared.limit, 20);
        let want = ["blue", "7", "x", "21"];
        let got: Vec<String> = prepared
            .params
            .iter()
            .map(|p| match p {
                Param::One(Value::Text(t)) => t.to_string(),
                Param::One(Value::Int(n)) => n.to_string(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(got, want);
        let args = [Value::Int(5), Value::Text(cursor_of("2:15").into())];
        let prepared = page.prepare(None, &args).unwrap();
        assert_eq!(prepared.statement, 0b100);
        assert_eq!(
            prepared.params[0],
            Param::One(Value::Null),
            "no caller, no rows"
        );
        assert_eq!(prepared.params[2], Param::One(Value::Int(15)));
        assert_eq!(prepared.params[3], Param::One(Value::Int(6)));
        let prepared = page.prepare(Some(""), &args).unwrap();
        assert_eq!(
            prepared.params[0],
            Param::One(Value::Null),
            "an empty tenant is none"
        );
    }

    #[test]
    fn only_cursors_of_this_page() {
        let page = page(
            vec![
                (
                    1,
                    Type::Text {
                        min_len: 0,
                        max_len: 10,
                        rule: None,
                    },
                ),
                (0, Type::INT),
            ],
            0,
        );
        let read = |text: &str| page.read_cursor(&cursor_of(text)).map_err(|p| p.field);
        assert_eq!(
            read("3:a:b2:15").unwrap(),
            [Value::Text("a:b".into()), Value::Int(15)]
        );
        assert_eq!(
            read("0:1:5").unwrap(),
            [Value::Text("".into()), Value::Int(5)]
        );
        for wrong in [
            "",
            "3:a:b",
            "3:a:b2:15x",
            "3:a:b2:1x",
            "3:a:b02:15",
            "9:a:b2:15",
            "x:a2:15",
            "11:aaaaaaaaaaa1:1",
            "1:a2:1.5",
        ] {
            assert_eq!(read(wrong), Err("cursor".into()), "{wrong}");
        }
        assert!(page.read_cursor("not base64!").is_err());
    }

    #[test]
    fn wrong_parts_are_refused() {
        let new = |n: usize, filters| {
            let statements = (0..n).map(|i| i.to_string().into()).collect();
            Page::new(statements, vec![], filters, 1, vec![], vec![(0, Type::INT)])
        };
        assert!(new(2, 0).is_ok());
        assert!(new(4, 1).is_ok());
        assert!(new(3, 1).is_err());
        assert!(new(2, 1).is_err());
    }
}
