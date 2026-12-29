//! One `[geo.NAME]`: a column of shapes on a table of the app.

use v2_sdk::{Error, Val, settings};

use crate::settings::refuse;
use crate::shape::Kind;

/// The type of the key of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyType {
    Int,
    Uuid,
    Text,
}

impl KeyType {
    /// The type of the parameter in SQL.
    pub(crate) fn cast(self) -> &'static str {
        match self {
            Self::Int => "bigint",
            Self::Uuid => "uuid",
            Self::Text => "text",
        }
    }

    /// Whether `text` can be a key, so that a wrong one is never a database error.
    pub(crate) fn fits(self, text: &str) -> bool {
        match self {
            Self::Int => text.parse::<i64>().is_ok(),
            Self::Uuid => {
                text.len() == 36
                    && text.bytes().enumerate().all(|(at, byte)| match at {
                        8 | 13 | 18 | 23 => byte == b'-',
                        _ => byte.is_ascii_hexdigit(),
                    })
            }
            Self::Text => !text.is_empty() && text.len() <= 1024 && !text.contains('\0'),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Layer {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) column: String,
    pub(crate) kind: Kind,
    pub(crate) srid: i64,
    pub(crate) key: String,
    pub(crate) key_type: KeyType,
    pub(crate) tenant: String,
    /// The column of `Deleted`: its rows are not there for any word.
    pub(crate) deleted: Option<String>,
    /// The column that `datetime` of OGC asks.
    pub(crate) time: Option<String>,
    pub(crate) properties: Vec<String>,
    pub(crate) title: String,
    /// Served as a collection of OGC API Features.
    pub(crate) publish: bool,
    /// The permission to read the collection; without it any signed-in caller.
    pub(crate) allow: Option<String>,
}

/// A name that may stand in SQL between quotes.
fn name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 63
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn column(place: &str, key: &str, value: Val) -> Result<String, Error> {
    let text = settings::text(place, key, value)?;
    if name(&text) { Ok(text) } else { Err(refuse(place, format_args!("{key} must be a name of lower-case letters, digits and _"))) }
}

fn flag(place: &str, key: &str, value: &Val) -> Result<bool, Error> {
    match value {
        Val::Bool(flag) => Ok(*flag),
        _ => Err(refuse(place, format_args!("{key} must be true or false"))),
    }
}

pub(crate) fn layer(entry: &str, pairs: Vec<(String, Val)>) -> Result<Layer, Error> {
    let place = format!("geo.{entry}");
    let place = place.as_str();
    if !name(entry) || entry.len() > 32 {
        return Err(refuse(place, "needs a name of at most 32 lower-case letters, digits and _"));
    }
    let mut made = Layer {
        name: entry.to_owned(),
        table: String::new(),
        column: String::new(),
        kind: Kind::Point,
        srid: 4326,
        key: "id".into(),
        key_type: KeyType::Int,
        tenant: "tenant_id".into(),
        deleted: None,
        time: None,
        properties: Vec::new(),
        title: entry.to_owned(),
        publish: false,
        allow: None,
    };
    let mut shaped = false;
    for (key, value) in pairs {
        match key.as_str() {
            "kind" => {}
            "table" => made.table = column(place, &key, value)?,
            "column" => made.column = column(place, &key, value)?,
            "shape" => {
                made.kind = match settings::text(place, &key, value)?.as_str() {
                    "point" => Kind::Point,
                    "line" => Kind::Line,
                    "polygon" => Kind::Polygon,
                    _ => return Err(refuse(place, "shape must be \"point\", \"line\" or \"polygon\"")),
                };
                shaped = true;
            }
            "srid" => made.srid = settings::int(place, &key, &value, 1..=999_999)?,
            "key" => made.key = column(place, &key, value)?,
            "key_type" => {
                made.key_type = match settings::text(place, &key, value)?.as_str() {
                    "int" => KeyType::Int,
                    "uuid" => KeyType::Uuid,
                    "text" => KeyType::Text,
                    _ => return Err(refuse(place, "key_type must be \"int\", \"uuid\" or \"text\"")),
                };
            }
            "tenant" => made.tenant = column(place, &key, value)?,
            "deleted" => made.deleted = Some(column(place, &key, value)?),
            "time" => made.time = Some(column(place, &key, value)?),
            "title" => made.title = settings::text(place, &key, value)?,
            "publish" => made.publish = flag(place, &key, &value)?,
            "allow" => made.allow = Some(settings::text(place, &key, value)?),
            "public" => {
                return Err(refuse(
                    place,
                    "cannot be public: every statement holds the tenant of a signed-in caller. Remove public",
                ));
            }
            "guards" | "rate" => {
                return Err(refuse(place, format_args!("does not take {key}; a collection takes allow, and the module limits the rate")));
            }
            "properties" => {
                let Val::List(items) = value else { return Err(refuse(place, "properties must be a list of columns")) };
                made.properties = items.into_iter().map(|item| column(place, "properties", item)).collect::<Result<_, _>>()?;
                // jsonb_build_object takes 100 arguments.
                if made.properties.len() > 50 {
                    return Err(refuse(place, "properties may name at most 50 columns"));
                }
            }
            other => return Err(refuse(place, format_args!("does not know {other}"))),
        }
    }
    if made.table.is_empty() || made.column.is_empty() || !shaped {
        return Err(refuse(place, "needs table, column and shape"));
    }
    if made.properties.contains(&made.column) || made.properties.contains(&made.tenant) {
        return Err(refuse(place, "properties may not name the shape or the tenant column"));
    }
    Ok(made)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn pairs() -> Vec<(String, Val)> {
        [("kind", "geo"), ("table", "parks"), ("column", "shape"), ("shape", "point")]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), Val::from(value)))
            .collect()
    }

    pub(crate) fn parks() -> Layer {
        let mut made = layer("parks", pairs()).unwrap();
        made.properties = vec!["name".into()];
        made.publish = true;
        made
    }

    #[test]
    fn sql_in_a_name_is_refused() {
        for key in ["table", "column", "key", "tenant", "deleted", "time"] {
            for bad in ["a\"; DROP TABLE x; --", "A", "1a", "a b", ""] {
                let mut all = pairs();
                all.push((key.to_owned(), Val::from(bad)));
                assert!(layer("parks", all).is_err(), "{key} {bad}");
            }
        }
    }

    #[test]
    fn what_a_collection_cannot_say_is_refused_at_the_start() {
        for key in ["public", "guards", "rate"] {
            let mut all = pairs();
            all.push((key.to_owned(), Val::Bool(true)));
            assert!(layer("parks", all).is_err(), "{key}");
        }
        assert!(layer("parks", pairs()[..3].to_vec()).is_err(), "no shape");
    }

    #[test]
    fn a_key_of_the_wrong_form_never_reaches_the_database() {
        assert!(KeyType::Int.fits("-5") && !KeyType::Int.fits("1 OR 1=1") && !KeyType::Int.fits("99999999999999999999"));
        assert!(KeyType::Uuid.fits("00000000-0000-0000-0000-0000000000ab") && !KeyType::Uuid.fits("ab"));
        assert!(KeyType::Text.fits("a'b") && !KeyType::Text.fits("a\0") && !KeyType::Text.fits(""));
    }
}
