//! `[userdata]` of vector.toml. A wrong value is refused at the start.

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::errors::invalid;

pub struct UserdataSettings {
    /// The database entry of the requests, "" for `[db]`.
    pub(crate) database: String,
    /// What a caller needs to ask for the data of another user.
    pub(crate) permission: String,
    /// The time limit of one marked method of the app, in seconds.
    pub(crate) work_seconds: i64,
    /// "dev" warns at the start of what an erase would leave.
    pub(crate) flavor: String,
}

impl UserdataSettings {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self {
            database: String::new(),
            permission: "userdata:others".into(),
            work_seconds: 60,
            flavor: String::new(),
        };
        for (key, value) in pairs {
            match (key.as_str(), value) {
                (_, Val::Null) | ("folder", _) => {}
                ("flavor", Val::Text(text)) => made.flavor = text,
                ("flavor", _) => {}
                ("database", Val::Text(text)) => made.database = text,
                ("permission", Val::Text(text)) if !text.is_empty() => made.permission = text,
                ("work_seconds", Val::Int(found @ 1..=3600)) => made.work_seconds = found,
                (key @ ("database" | "permission" | "work_seconds"), _) => {
                    return Err(invalid(format!(
                        "correct [userdata] {key}: database is a text, permission a name and work_seconds is \
                         from 1 to 3600"
                    )));
                }
                (key, _) => {
                    return Err(settings::unknown("userdata", key, &["database", "permission", "work_seconds"]));
                }
            }
        }
        Ok(made)
    }
}

impl Settings for UserdataSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs("userdata", args)?)
    }
}
