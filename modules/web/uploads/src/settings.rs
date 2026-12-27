//! The `[uploads]` section. A wrong value is refused at the start with its name.

use v2_sdk::{Args, Error, Settings, Val, settings};

const PLACE: &str = "uploads";
const KEYS: [&str; 6] = ["path", "storage", "permission", "max_size", "max_open", "hours"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The path of the routes. The engine moves them there; here it makes `Location`.
    pub(crate) path: String,
    /// The entry of `[storage]`; "" is `[storage]`.
    pub(crate) storage: String,
    /// What the signed-in user must hold.
    pub(crate) permission: String,
    pub(crate) max_size: u64,
    /// Uploads of one user that are not complete.
    pub(crate) max_open: usize,
    /// How long an upload may take, and how long it is kept.
    pub(crate) seconds: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            path: "/uploads".into(),
            storage: String::new(),
            permission: "uploads:write".into(),
            max_size: 50 << 20,
            max_open: 5,
            seconds: 24 * 3600,
        }
    }
}

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        for (key, value) in pairs {
            match key.as_str() {
                "folder" | "flavor" => {}
                "path" => made.path = settings::text(PLACE, &key, value)?,
                "storage" => made.storage = settings::text(PLACE, &key, value)?,
                "permission" => made.permission = settings::text(PLACE, &key, value)?,
                // At most what 8 MiB parts and the most parts of one upload hold.
                "max_size" => made.max_size = settings::int(PLACE, &key, &value, 1..=8 << 30)? as u64,
                "max_open" => made.max_open = settings::int(PLACE, &key, &value, 1..=5)? as usize,
                "hours" => made.seconds = settings::int(PLACE, &key, &value, 1..=168)? as u64 * 3600,
                other => return Err(settings::unknown(PLACE, other, &KEYS)),
            }
        }
        Ok(made)
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs(PLACE, args)?)
    }
}
