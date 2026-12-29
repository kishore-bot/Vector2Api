//! `[static]` and `[static.NAME]`. The key of the folder is `dir`: the engine
//! keeps the key `folder` for the folder of the app.

use std::path::PathBuf;

use v2_sdk::{Args, Error, Settings, Val, settings};

const PLACE: &str = "static";
const KEYS: [&str; 4] = ["dir", "path", "memory", "small"];
/// Bytes of memory for small files, and the biggest file that is small.
const MEMORY: u64 = 32 << 20;
const SMALL: u64 = 256 << 10;
/// An answer is one cell, so a file in memory stays well under its limit.
const MOST_SMALL: u64 = 8 << 20;

/// One folder. The engine serves it below the `path` beside its `dir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// The name of `[static.NAME]`; "" for `[static]`.
    pub entry: String,
    /// Starts with `/`, does not end with `/`.
    pub path: String,
    pub dir: PathBuf,
}

#[derive(Debug)]
pub struct Config {
    pub(crate) mounts: Vec<Mount>,
    pub(crate) memory: u64,
    pub(crate) small: u64,
}

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[{PLACE}] {message}"))
}

/// The path of a mount: `/` and names, no `/` at the end.
fn web_path(place: &str, value: Val) -> Result<String, Error> {
    let path = settings::text(place, "path", value)?;
    let names_ok = path.strip_prefix('/').is_some_and(|rest| {
        !rest.is_empty()
            && rest.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
            })
    });
    if !names_ok {
        return Err(refuse(format_args!("path must be such as \"/assets\": not \"/\" alone and no / at the end (at [{place}])")));
    }
    Ok(path)
}

/// The pairs of a sub-table, which arrives as TOML text.
fn sub_pairs(name: &str, text: &str) -> Result<Vec<(String, Val)>, Error> {
    let wrong = || refuse(format_args!("{name} is not a key. A folder is [static.{name}] with dir = \"...\""));
    let table: toml::Table = toml::from_str(&format!("v = {text}")).map_err(|_| wrong())?;
    let Some(toml::Value::Table(table)) = table.get("v") else { return Err(wrong()) };
    table
        .iter()
        .map(|(key, value)| {
            let value = match value {
                toml::Value::String(text) => Val::Text(text.clone()),
                toml::Value::Integer(number) => Val::Int(*number),
                _ => return Err(refuse(format_args!("[static.{name}] {key} must be a text"))),
            };
            Ok((key.clone(), value))
        })
        .collect()
}

impl Config {
    /// Reads the pairs of the section. `app` is the folder of the app.
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>, app: &str) -> Result<Self, Error> {
        let (mut memory, mut small) = (MEMORY, SMALL);
        let (mut dir, mut path) = (None, None);
        let mut mounts = Vec::new();
        for (key, value) in pairs {
            match key.as_str() {
                "folder" | "flavor" => {}
                "dir" => dir = Some(settings::text(PLACE, "dir", value)?),
                "path" => path = Some(web_path(PLACE, value)?),
                "memory" => memory = settings::int(PLACE, &key, &value, 0..=1 << 32)? as u64,
                "small" => small = settings::int(PLACE, &key, &value, 0..=MOST_SMALL as i64)? as u64,
                name => {
                    let Val::Text(text) = value else {
                        return Err(settings::unknown(PLACE, name, &KEYS));
                    };
                    mounts.push(entry(name, &text, app)?);
                }
            }
        }
        match (dir, path) {
            (Some(dir), Some(path)) => mounts.push(Mount { entry: String::new(), path, dir: under(app, &dir) }),
            (Some(_), None) => return Err(refuse("has dir but no path. Add path = \"/assets\"")),
            (None, Some(_)) => return Err(refuse("has path but no dir. Add dir = \"public\"")),
            (None, None) => {}
        }
        if mounts.is_empty() {
            return Err(refuse("names no folder. Add dir = \"public\", or a table [static.NAME] with dir"));
        }
        Ok(Self { mounts, memory, small })
    }

    /// Every folder of the settings must be a folder.
    pub(crate) fn folders_exist(&self) -> Result<(), Error> {
        match self.mounts.iter().find(|mount| !mount.dir.is_dir()) {
            None => Ok(()),
            Some(mount) => Err(refuse(format_args!(
                "there is no folder {} for {}. Make it, or change dir",
                mount.dir.file_name().and_then(|name| name.to_str()).unwrap_or("?"),
                mount.path
            ))),
        }
    }
}

fn under(app: &str, dir: &str) -> PathBuf {
    PathBuf::from(app).join(dir)
}

fn entry(name: &str, text: &str, app: &str) -> Result<Mount, Error> {
    let place = format!("static.{name}");
    let (mut dir, mut path) = (None, None);
    for (key, value) in sub_pairs(name, text)? {
        match key.as_str() {
            "dir" => dir = Some(settings::text(&place, "dir", value)?),
            "path" => path = Some(web_path(&place, value)?),
            other => return Err(settings::unknown(&place, other, &["dir", "path"])),
        }
    }
    let dir = dir.ok_or_else(|| refuse(format_args!("[{place}] needs dir = \"...\"")))?;
    let path = path.ok_or_else(|| refuse(format_args!("[{place}] needs path = \"/{name}\"")))?;
    Ok(Mount { entry: name.to_owned(), path, dir: under(app, &dir) })
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let app = args.folder()?.to_owned();
        Self::from_pairs(settings::pairs(PLACE, args)?, &app)
    }
}
