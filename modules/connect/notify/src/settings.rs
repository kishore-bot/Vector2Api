//! The `[notify]` section. A wrong value is refused at the start with its name.

use v2_sdk::{Args, Error, Settings, Val};

use crate::errors::invalid;
use crate::send::Ways;

#[derive(Clone)]
pub struct NotifySettings {
    /// The database entry of the tables; "" is `[db]`.
    pub(crate) database: String,
    /// The ways for a user who chose nothing.
    pub(crate) ways: Ways,
    /// Notifications of one user in an hour.
    pub(crate) per_hour: i64,
    /// Days that a notification stays.
    pub(crate) keep_days: i64,
}

/// A list of ways. The engine sends a TOML array as its TOML text.
fn ways(raw: &str) -> Result<Ways, Error> {
    let wrong = || invalid("set [notify] ways to a list of texts, such as ways = [\"site\", \"mail\"]");
    let table: toml::Table = format!("v = {raw}").parse().map_err(|_| wrong())?;
    let items = table.get("v").and_then(toml::Value::as_array).ok_or_else(wrong)?;
    let names = items.iter().map(|item| item.as_str().ok_or_else(wrong)).collect::<Result<Vec<_>, _>>()?;
    Ways::read(&names)
}

impl NotifySettings {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self { database: String::new(), ways: Ways::SITE, per_hour: 30, keep_days: 90 };
        for (key, value) in pairs {
            match (key.as_str(), value) {
                (_, Val::Null) | ("folder" | "flavor", _) => {}
                ("database", Val::Text(text)) => made.database = text,
                ("ways", Val::Text(raw)) => made.ways = ways(&raw)?,
                ("per_hour", Val::Int(found @ 1..=10_000)) => made.per_hour = found,
                ("keep_days", Val::Int(found @ 1..=3650)) => made.keep_days = found,
                (key, _) => {
                    return Err(invalid(format!(
                        "remove {key} from [notify] or correct it. The keys are database, ways (a list), \
                         per_hour (1 to 10000) and keep_days (1 to 3650)"
                    )));
                }
            }
        }
        Ok(made)
    }
}

impl Settings for NotifySettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let wrong = || invalid("make [notify] a table of keys and values");
        let Val::List(items) = args.to_val() else { return Err(wrong()) };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let Val::List(pair) = item else { return Err(wrong()) };
            match <[Val; 2]>::try_from(pair) {
                Ok([Val::Text(key), value]) => pairs.push((key, value)),
                _ => return Err(wrong()),
            }
        }
        Self::from_pairs(pairs)
    }
}

#[cfg(test)]
mod tests {
    use super::{NotifySettings, Val};

    fn read(value: Val) -> Option<Vec<&'static str>> {
        NotifySettings::from_pairs(vec![("ways".to_owned(), value)]).ok().map(|made| made.ways.names())
    }

    #[test]
    fn a_list_comes_as_the_text_of_its_toml() {
        assert_eq!(read(Val::from("[\"mail\", \"site\"]")), Some(vec!["site", "mail"]));
        assert_eq!(read(Val::from("[]")), Some(Vec::new()));
        for wrong in [Val::from("site"), Val::from("[1]"), Val::from("[\"sms\"]"), Val::Int(1)] {
            assert_eq!(read(wrong), None);
        }
    }
}
