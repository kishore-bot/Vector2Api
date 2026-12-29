//! The `[notify]` section. A wrong value is refused at the start with its name.

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::errors::invalid;
use crate::gateways::{self, Gateways};
use crate::send::Limits;
use crate::ways::Ways;

#[derive(Clone)]
pub struct NotifySettings {
    /// The database entry of the tables; "" is `[db]`.
    pub(crate) database: String,
    /// The ways for a user who chose nothing.
    pub(crate) ways: Ways,
    pub(crate) limits: Limits,
    /// SMS and push.
    pub(crate) gateways: Gateways,
    /// Days that a notification stays.
    pub(crate) keep_days: i64,
}

/// The list of ways, such as `["site", "mail"]`.
fn ways(value: Val) -> Result<Ways, Error> {
    let names = settings::texts("notify", "ways", value)?;
    Ways::read(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

impl NotifySettings {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let limits = Limits { per_hour: 30, sms_per_hour: 100, push_per_hour: 1000 };
        let gateways = Gateways::default();
        let mut made = Self { database: String::new(), ways: Ways::SITE, limits, gateways, keep_days: 90 };
        for (key, value) in pairs {
            match (key.as_str(), value) {
                (key, value) if gateways::KEYS.contains(&key) && value != Val::Null => {
                    made.gateways.set(key, value)?;
                }
                (_, Val::Null) | ("folder", _) => {}
                ("database", Val::Text(text)) => made.database = text,
                ("ways", value) => made.ways = ways(value)?,
                ("per_hour", Val::Int(found @ 1..=10_000)) => made.limits.per_hour = found,
                ("sms_per_hour", Val::Int(found @ 1..=100_000)) => made.limits.sms_per_hour = found,
                ("push_per_hour", Val::Int(found @ 1..=1_000_000)) => made.limits.push_per_hour = found,
                ("keep_days", Val::Int(found @ 1..=3650)) => made.keep_days = found,
                (key @ ("database" | "per_hour" | "sms_per_hour" | "push_per_hour" | "keep_days"), _) => {
                    return Err(invalid(format!(
                        "correct [notify] {key}: database is a text; per_hour is from 1 to 10000, sms_per_hour \
                         from 1 to 100000, push_per_hour from 1 to 1000000 and keep_days from 1 to 3650"
                    )));
                }
                (key, _) => {
                    let known = [
                        "database", "ways", "per_hour", "sms_per_hour", "push_per_hour", "keep_days",
                        "sms_account", "sms_sender", "push_project", "push_client_email",
                    ];
                    return Err(settings::unknown("notify", key, &known));
                }
            }
        }
        made.gateways.check()?;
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
    fn ways_are_a_list_of_names() {
        let list = |names: &[&str]| Val::list(names.iter().map(|name| Val::from(*name)));
        assert_eq!(read(list(&["mail", "site"])), Some(vec!["site", "mail"]));
        assert_eq!(read(list(&[])), Some(Vec::new()));
        for wrong in [Val::from("site"), Val::list([Val::Int(1)]), list(&["fax"]), Val::Int(1)] {
            assert_eq!(read(wrong), None);
        }
    }
}
