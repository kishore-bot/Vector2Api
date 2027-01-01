//! `[storage]` and `[storage.NAME]` in vector.toml: where files are kept, how big
//! they may be, and how links are signed. Every entry is read and checked here,
//! whatever its kind, so a wrong one is refused before the server starts.
//! The keys of a cloud provider are read in `settings_cloud.rs`.

use std::collections::HashSet;

use v2_sdk::{Args, Error, Val};

use crate::error::settings;
use crate::limits::{
    DEFAULT_LINK_SECONDS, DEFAULT_MAX_SIZE, MAX_FILE_BYTES, MAX_LINK_SECONDS, MAX_UPLOAD_MEMORY, MIN_UPLOAD_MEMORY,
};
use crate::settings_cloud;

/// The smallest signing key that is accepted, in bytes.
const MIN_KEY_BYTES: usize = 32;
/// Default folder for local files, relative to the project folder.
const DEFAULT_PATH: &str = ".vector/files";
/// Default address of signed links.
const DEFAULT_LINK_PREFIX: &str = "/files";
/// Every key that an entry may have. Any other key is a mistake and is refused.
const KEYS: &[&str] = &[
    "kind", "path", "max_size", "max_link_seconds", "link_prefix", "signing_key", "bucket", "prefix",
    "endpoint", "region", "access_key", "secret_key", "credential", "project", "upload_memory",
];

/// The provider of an entry. The module of each kind gives its own services.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Local,
    S3,
    Gcs,
    Azure,
}

impl Kind {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "local" => Some(Self::Local),
            "s3" => Some(Self::S3),
            "gcs" => Some(Self::Gcs),
            "azure" => Some(Self::Azure),
            _ => None,
        }
    }
}

/// One entry, read and checked. Its secrets are plain text here, so this type
/// has no `Debug`: nothing can print it by accident.
pub struct Settings {
    pub kind: Kind,
    /// The app folder, absolute, from the engine. Local files live under it.
    pub folder: String,
    /// `dev`, `uat` or `release`. Plain http endpoints are allowed in `dev` only.
    pub flavor: String,
    /// Local: the folder for files, relative to the project folder.
    pub path: String,
    pub max_size: u64,
    pub max_link_seconds: u64,
    pub link_prefix: String,
    /// Signs read links and share links. At least 32 bytes.
    pub signing_key: Option<Vec<u8>>,
    pub bucket: Option<String>,
    pub prefix: String,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub access_key: Option<String>,
    pub secret_key: Option<String>,
    pub credential: Option<String>,
    pub project: Option<String>,
    /// Cloud: memory for the part buffers of the whole module. The largest value
    /// that an entry of the module gives counts.
    pub upload_memory: Option<u64>,
}

#[cfg(test)]
impl Entries {
    /// One `[storage]` entry of kind `local`, for tests.
    pub(crate) fn one_for_tests() -> Self {
        let pairs = vec![
            ("kind".to_owned(), "local".to_owned()),
            ("signing_key".to_owned(), "0123456789012345678901234567890a".to_owned()),
        ];
        let settings = Settings::from_pairs(pairs, "/app", "dev").expect("test settings");
        Self(vec![Named { name: String::new(), settings }])
    }
}

/// An entry and its name: `""` for `[storage]`, `"logs"` for `[storage.logs]`.
pub struct Named {
    pub name: String,
    pub settings: Settings,
}

/// Every entry of `[storage]`, as the engine gives them to a module.
pub struct Entries(Vec<Named>);

impl Entries {
    /// Every entry, of every kind. A module keeps the ones of its own kind.
    pub fn iter(&self) -> impl Iterator<Item = &Named> {
        self.0.iter()
    }

    pub fn into_vec(self) -> Vec<Named> {
        self.0
    }
}

impl v2_sdk::Settings for Entries {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let folder = args.folder()?;
        if !std::path::Path::new(folder).is_absolute() {
            return Err(settings("the app folder the engine sent is not absolute"));
        }
        let flavor = args.flavor()?;
        let mut found: Vec<Named> = Vec::new();
        for (name, inner) in args.entries()? {
            if found.iter().any(|seen| seen.name == name) {
                return Err(settings(format!("[storage.{name}] is written twice; keep one")));
            }
            let pairs = pairs_of(&inner)?;
            found.push(Named { name: name.to_owned(), settings: Settings::from_pairs(pairs, folder, flavor)? });
        }
        Ok(Self(found))
    }
}

impl Settings {
    /// Reads one entry from its `[key, value]` pairs. A null value means "not set".
    fn from_pairs(pairs: Vec<(String, String)>, folder: &str, flavor: &str) -> Result<Self, Error> {
        let mut seen = HashSet::new();
        for (key, _) in &pairs {
            if !KEYS.contains(&key.as_str()) {
                return Err(settings(format!("the storage setting {key:?} is not known")));
            }
            if !seen.insert(key.as_str()) {
                return Err(settings(format!("the storage setting {key:?} is written twice")));
            }
        }
        let get = |key: &str| pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
        let kind_text = get("kind").ok_or_else(|| settings("a [storage] entry needs kind = \"local\", \"s3\", \"gcs\" or \"azure\""))?;
        let kind = Kind::parse(&kind_text)
            .ok_or_else(|| settings("storage kind must be \"local\", \"s3\", \"gcs\" or \"azure\""))?;
        let settings = Self {
            kind,
            folder: folder.to_owned(),
            flavor: flavor.to_owned(),
            path: get("path").unwrap_or_else(|| DEFAULT_PATH.to_owned()),
            max_size: number(get("max_size"), "max_size", DEFAULT_MAX_SIZE, 1, MAX_FILE_BYTES)?,
            max_link_seconds: number(get("max_link_seconds"), "max_link_seconds", DEFAULT_LINK_SECONDS, 1, MAX_LINK_SECONDS)?,
            link_prefix: get("link_prefix").unwrap_or_else(|| DEFAULT_LINK_PREFIX.to_owned()),
            signing_key: get("signing_key").map(String::into_bytes),
            bucket: get("bucket"),
            prefix: get("prefix").unwrap_or_default(),
            endpoint: get("endpoint"),
            region: get("region"),
            access_key: get("access_key"),
            secret_key: get("secret_key"),
            credential: get("credential"),
            project: get("project"),
            upload_memory: get("upload_memory")
                .map(|text| number(Some(text), "upload_memory", 0, MIN_UPLOAD_MEMORY, MAX_UPLOAD_MEMORY))
                .transpose()?,
        };
        settings.check()?;
        Ok(settings)
    }

    fn check(&self) -> Result<(), Error> {
        if self.kind == Kind::Local {
            check_local_path(&self.path)?;
        } else {
            settings_cloud::check(self)?;
        }
        check_link_prefix(&self.link_prefix)?;
        if let Some(key) = &self.signing_key
            && key.len() < MIN_KEY_BYTES
        {
            return Err(settings(format!("storage signing_key needs at least {MIN_KEY_BYTES} bytes")));
        }
        Ok(())
    }
}

/// A whole number in `low..=high`, or the default when it is not given.
fn number(text: Option<String>, key: &str, default: u64, low: u64, high: u64) -> Result<u64, Error> {
    let Some(text) = text else {
        return Ok(default);
    };
    let value: u64 = text.parse().map_err(|_| settings(format!("storage {key} must be a whole number")))?;
    if (low..=high).contains(&value) {
        Ok(value)
    } else {
        Err(settings(format!("storage {key} must be from {low} to {high}")))
    }
}

/// The local folder must be inside the project: relative, no `..`, no `\`, no `:`.
fn check_local_path(path: &str) -> Result<(), Error> {
    let bad = path.is_empty()
        || path.len() > 4096
        || path.starts_with('/')
        || path.bytes().any(|b| b == b'\\' || b == b':' || b == 0)
        || path.split('/').any(|part| part == "..");
    if bad {
        return Err(settings("storage path must be a folder inside the project, without .. or an absolute path"));
    }
    Ok(())
}

/// The address of links: starts with `/`, does not end with `/`, and holds no
/// space, `?`, `#` or `\`, so that a link can never be read as another address.
fn check_link_prefix(prefix: &str) -> Result<(), Error> {
    let bad = !prefix.starts_with('/')
        || prefix.ends_with('/')
        || prefix.chars().any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '\\'));
    if bad {
        return Err(settings("storage link_prefix must start with / and not end with /, and hold no spaces, ?, # or \\"));
    }
    Ok(())
}

/// The `[key, value]` pairs of one entry. A null is dropped (the default applies);
/// a number or a boolean becomes its text; a list or bytes is refused.
fn pairs_of(inner: &Args<'_>) -> Result<Vec<(String, String)>, Error> {
    let Val::List(items) = inner.to_val() else {
        return Err(settings("a storage entry must be a list of [key, value] pairs"));
    };
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        let Val::List(mut pair) = item else {
            return Err(settings("each storage setting must be a [key, value] pair"));
        };
        if pair.len() != 2 {
            return Err(settings("each storage setting must be a [key, value] pair"));
        }
        let value = pair.pop().unwrap_or(Val::Null);
        let key = match pair.pop() {
            Some(Val::Text(key)) => key,
            _ => return Err(settings("a storage setting key must be text")),
        };
        let text = match value {
            Val::Null => continue,
            Val::Text(text) => text,
            Val::Int(number) => number.to_string(),
            Val::Float(number) => number.to_string(),
            Val::Bool(flag) => flag.to_string(),
            Val::Bytes(_) | Val::List(_) => {
                return Err(settings(format!("the storage setting {key:?} must be text, a number or a boolean")));
            }
        };
        pairs.push((key, text));
    }
    Ok(pairs)
}
