//! The `[files]` section. A wrong value is refused at the start with its name.

use v2_sdk::{Args, Error, Settings, Val, settings};

const PLACE: &str = "files";
const KEYS: [&str; 6] = ["storage", "read", "write", "quota", "dav", "small"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The entry of `[storage]`; "" is `[storage]`.
    pub(crate) storage: String,
    pub(crate) read: String,
    pub(crate) write: String,
    /// Bytes that one tenant may keep.
    pub(crate) quota: u64,
    /// The path of WebDAV, where the engine mounts it; also used in its answers.
    /// Without the setting there is no WebDAV.
    pub(crate) dav: Option<String>,
    /// The biggest file that is answered from memory.
    pub(crate) small: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            storage: String::new(),
            read: "files:read".into(),
            write: "files:write".into(),
            quota: 10 << 30,
            dav: None,
            small: 256 << 10,
        }
    }
}

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        for (key, value) in pairs {
            match key.as_str() {
                "folder" | "flavor" => {}
                "storage" => made.storage = settings::text(PLACE, &key, value)?,
                "read" => made.read = settings::text(PLACE, &key, value)?,
                "write" => made.write = settings::text(PLACE, &key, value)?,
                "quota" => made.quota = settings::int(PLACE, &key, &value, 1..=1 << 50)? as u64,
                "small" => made.small = settings::int(PLACE, &key, &value, 0..=8 << 20)? as u64,
                "dav" => {
                    let path = settings::text(PLACE, &key, value)?;
                    if !path.starts_with('/') || path.ends_with('/') || path.contains(['?', '#', '\\', ' ']) {
                        let text = "[files] dav must be a path such as \"/dav\", without / at the end";
                        return Err(Error::refused("bad_settings", text));
                    }
                    made.dav = Some(path);
                }
                other => return Err(settings::unknown(PLACE, other, &KEYS)),
            }
        }
        Ok(made)
    }
}

impl Config {
    /// The path of WebDAV. Without the setting there is no route, so the value
    /// is used by tests only.
    pub(crate) fn prefix(&self) -> &str {
        self.dav.as_deref().unwrap_or("/dav")
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs(PLACE, args)?)
    }
}
