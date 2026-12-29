//! Revision files: one JSON file per schema change, numbered and chained by
//! checksum. Format 1, as in 1.0.0: `NNNN_name.json` with `format`, `version`,
//! `name`, `parent` (checksum of the revision before, empty for the first),
//! `renames`, `schema` and `checksum`.
//!
//! The checksum is sha256 over the body in compact JSON. The field order is
//! fixed by the struct and the maps are sorted, so the same content always gives
//! the same checksum, whatever the editor did to the whitespace.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::snapshot::Snapshot;

const FORMAT: u32 = 1;
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_TOTAL: u64 = 16 * MAX_FILE;
const MAX_FILES: usize = 1000;

/// What a checksum covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub format: u32,
    pub version: u32,
    pub name: String,
    pub parent: String,
    pub renames: BTreeMap<String, String>,
    pub schema: Snapshot,
}

/// A checked link in the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub body: Body,
    pub checksum: String,
}

/// The file as it is on disk: the body and its checksum.
#[derive(Serialize, Deserialize)]
struct File {
    #[serde(flatten)]
    body: Body,
    checksum: String,
}

/// # Errors
/// The body cannot be written as JSON. This does not happen for these types.
pub fn checksum(body: &Body) -> Result<String, Error> {
    let bytes = serde_json::to_vec(body)
        .map_err(|error| Error::History(format!("cannot encode a revision: {error}")))?;
    let mut context = Context::new(&SHA256);
    context.update(&bytes);
    Ok(hex(context.finish().as_ref()))
}

/// A digest over several texts. Each text is prefixed with its length, so
/// `("ab", "c")` and `("a", "bc")` give different digests.
#[must_use]
pub fn digest_parts(parts: &[&str]) -> String {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(format!("{}:", part.len()).as_bytes());
        context.update(part.as_bytes());
    }
    hex(context.finish().as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `0001_name.json` for version 1.
#[must_use]
pub fn file_name(version: u32, name: &str) -> String {
    format!("{version:04}_{name}.json")
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Reads the whole chain. A gap, a duplicate, an edited file or a missing parent is an error.
/// Blocking I/O: call it from a blocking thread.
///
/// # Errors
/// A file is missing, too big, edited, or out of order.
pub fn read_dir(folder: &Path) -> Result<Vec<Revision>, Error> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::Io(error.to_string())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| Error::Io(error.to_string()))?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            paths.push(path);
        }
        if paths.len() > MAX_FILES {
            return Err(Error::History("too many migration files, consolidate history before continuing".into()));
        }
    }
    paths.sort();
    let mut out: Vec<Revision> = Vec::with_capacity(paths.len());
    let mut total = 0u64;
    for path in paths {
        let file_name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let raw = read_limited(&path)?;
        total += raw.len() as u64;
        if total > MAX_TOTAL {
            return Err(Error::History("migration history too large, consolidate it before continuing".into()));
        }
        let file: File = serde_json::from_slice(&raw).map_err(|_| {
            Error::History(format!("invalid migration {file_name}, restore the original file"))
        })?;
        let revision = Revision { body: file.body, checksum: file.checksum };
        let expected = u32::try_from(out.len() + 1).unwrap_or(u32::MAX);
        validate(&revision, &file_name, out.last(), expected)?;
        out.push(revision);
    }
    Ok(out)
}

fn read_limited(path: &Path) -> Result<Vec<u8>, Error> {
    let file = fs::File::open(path).map_err(|error| Error::Io(error.to_string()))?;
    let mut raw = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut raw)
        .map_err(|error| Error::Io(error.to_string()))?;
    if raw.len() as u64 > MAX_FILE {
        return Err(Error::History("a migration file is too large, consolidate the history".into()));
    }
    Ok(raw)
}

fn validate(revision: &Revision, file_name: &str, previous: Option<&Revision>, expected: u32) -> Result<(), Error> {
    let body = &revision.body;
    let parent = previous.map_or("", |item| item.checksum.as_str());
    let order_ok = body.format == FORMAT && body.version == expected && body.parent == parent;
    if !order_ok || !valid_name(&body.name) {
        return Err(Error::History(format!(
            "invalid migration order, format or name in {file_name}: restore the original migration files"
        )));
    }
    if checksum(body)? != revision.checksum || file_name != file_name_of(body) {
        return Err(Error::History(format!(
            "checksum or file name mismatch in {file_name}: restore the original file"
        )));
    }
    Ok(())
}

fn file_name_of(body: &Body) -> String {
    file_name(body.version, &body.name)
}

/// Writes the next revision as a new file. It never overwrites: a second writer
/// that picks the same number gets an error. The caller plans the schema first.
///
/// # Errors
/// The name is invalid, the limits are reached, or the file cannot be written.
pub fn append(
    folder: &Path,
    previous: &[Revision],
    name: &str,
    schema: Snapshot,
    renames: BTreeMap<String, String>,
) -> Result<Revision, Error> {
    if !valid_name(name) {
        return Err(Error::History("invalid revision name, use letters, digits, _ and - (at most 64)".into()));
    }
    if previous.len() >= MAX_FILES {
        return Err(Error::History("migration limit reached, consolidate the project history".into()));
    }
    let version = u32::try_from(previous.len() + 1).unwrap_or(u32::MAX);
    let parent = previous.last().map_or_else(String::new, |item| item.checksum.clone());
    let body = Body { format: FORMAT, version, name: name.to_owned(), parent, renames, schema };
    let checksum = checksum(&body)?;
    let file = File { body: body.clone(), checksum: checksum.clone() };
    let mut encoded = serde_json::to_vec_pretty(&file)
        .map_err(|error| Error::History(format!("cannot encode a revision: {error}")))?;
    encoded.push(b'\n');
    if encoded.len() as u64 > MAX_FILE {
        return Err(Error::History("the revision is too large, split the models".into()));
    }
    fs::create_dir_all(folder).map_err(|error| Error::Io(error.to_string()))?;
    let target = folder.join(file_name_of(&body));
    let temp = folder.join(format!(".{}.tmp", file_name_of(&body)));
    fs::write(&temp, &encoded).map_err(|error| Error::Io(error.to_string()))?;
    let linked = fs::hard_link(&temp, &target);
    let _ = fs::remove_file(&temp);
    linked.map_err(|_| {
        Error::History(format!(
            "{} already exists: another writer took this number, run it again",
            file_name_of(&body)
        ))
    })?;
    Ok(Revision { body, checksum })
}

impl Revision {
    /// The renames of the inverse operation: the new names map back to the old ones.
    #[must_use]
    pub fn reverse(&self) -> BTreeMap<String, String> {
        reverse_renames(&self.body.renames)
    }
}

/// Table renames map back to the old name. Column renames map back to the old column name.
#[must_use]
pub fn reverse_renames(renames: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (source, target) in renames {
        match source.split_once('.') {
            Some((table, field)) => {
                let table = renames.get(table).map_or(table, String::as_str);
                out.insert(format!("{table}.{target}"), field.to_owned());
            }
            None => {
                out.insert(target.clone(), source.clone());
            }
        }
    }
    out
}
