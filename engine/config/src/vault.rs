//! Encrypted secrets.
//!
//! `secrets.toml` holds the names in the open and the values encrypted, so it
//! belongs into Git. Each flavor has its own key in `.vector/keys/`, which does
//! not. A server gets its key as a file too, named by `VECTOR_KEY_FILE`.
//!
//! A value is AES-256-GCM with a new random nonce, bound to its flavor and
//! name: a copy moved to another place does not open. It is written as
//! `v2:KEY ID:BASE64`, or `v1:BASE64` in files of older versions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use v2_core::{StartupError, refuse};

use crate::file::bad_toml;
use crate::private::{private_folder, replace};

pub const FILE: &str = "secrets.toml";
/// Names the key file of a server.
pub const KEY_FILE_VARIABLE: &str = "VECTOR_KEY_FILE";

/// Old keys kept for reading after `rotate`, until `retire` removes them.
const MOST_OLD_KEYS: usize = 8;
const HEAD: &str =
    "# Made by `vector2 secrets`. The values are encrypted, so this file belongs into Git.\n";
const KEY_HEAD: &str = "vector-key-1:";

type Result<T> = std::result::Result<T, StartupError>;
type Key = [u8; 32];

pub struct Vault {
    folder: PathBuf,
    flavor: String,
    /// The sealed values of every flavor, by name.
    all: BTreeMap<String, BTreeMap<String, String>>,
}

/// `section.field`, or `section.entry.field` for a named entry such as `[db.logs]`.
/// The section and the field are names that a class may read, or `server` or `app`.
pub(crate) fn secret_name(name: &str) -> bool {
    let word = |text: &str| crate::file::free_section(text) || ["server", "app", "advisor"].contains(&text);
    // The one secret of `[security]`: the key of the DPoP nonce.
    if name == "security.dpop_nonce_key" {
        return true;
    }
    let entry = |text: &str| {
        !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    match name.split('.').collect::<Vec<_>>()[..] {
        [section, field] => word(section) && word(field),
        [section, one, field] => word(section) && entry(one) && word(field),
        _ => false,
    }
}

impl Vault {
    /// Reads the names. Needs no key.
    pub fn open(folder: &Path, flavor: &str) -> Result<Self> {
        let path = folder.join(FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => refuse!("cannot read {}: {error}", path.display()),
        };
        let table: toml::Table = text
            .parse()
            .map_err(|error| bad_toml(&path.display().to_string(), &text, &error))?;
        let mut all = BTreeMap::new();
        for (flavor, values) in table {
            let Ok(values) = values.try_into() else {
                refuse!(
                    "{}: {flavor} is damaged. Use `vector2 secrets` to change it",
                    path.display()
                );
            };
            all.insert(flavor, values);
        }
        Ok(Self {
            folder: folder.into(),
            flavor: flavor.into(),
            all,
        })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.mine().map(|(name, _)| name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.sealed(name).is_some()
    }

    /// The flavors that have secrets.
    pub fn flavors(&self) -> impl Iterator<Item = &str> {
        let filled = self.all.iter().filter(|(_, values)| !values.is_empty());
        filled.map(|(flavor, _)| flavor.as_str())
    }

    fn mine(&self) -> impl Iterator<Item = (&str, &str)> {
        let mine = self.all.get(&self.flavor).into_iter().flatten();
        mine.map(|(name, sealed)| (name.as_str(), sealed.as_str()))
    }

    fn sealed(&self, name: &str) -> Option<&str> {
        self.all.get(&self.flavor)?.get(name).map(String::as_str)
    }

    pub fn get(&self, name: &str) -> Result<String> {
        let Some(sealed) = self.sealed(name) else {
            refuse!("there is no {name} for {}", self.flavor);
        };
        let failed =
            |why: &str| StartupError::new(format!("cannot open {name} for {}: {why}", self.flavor));
        let (wanted, data) =
            unpack(sealed).ok_or_else(|| failed("it is written in an unknown way"))?;
        // The key that the value names comes first.
        let mut keys = vec![self.key()?];
        keys.extend(self.old_keys()?);
        keys.sort_by_key(|key| Some(key_id(key)) != wanted);
        let context = self.context(name);
        keys.iter()
            .find_map(|key| unseal(key, &data, &context))
            .ok_or_else(|| failed("the key does not fit, or the data was changed"))
    }

    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        if !secret_name(name) {
            refuse!("write '{name}' as section.field, for example: shop.api_key, or db.logs.password for [db.logs]");
        }
        if value.is_empty() {
            refuse!("the value is empty. Nothing was changed");
        }
        let sealed = seal(&self.key()?, value, &self.context(name))?;
        let mine = self.all.entry(self.flavor.clone()).or_default();
        mine.insert(name.into(), sealed);
        self.save()
    }

    pub fn remove(&mut self, name: &str) -> Result<()> {
        let mine = self.all.get_mut(&self.flavor);
        if mine.and_then(|mine| mine.remove(name)).is_none() {
            refuse!("there is no {name} for {}", self.flavor);
        }
        self.save()
    }

    /// Makes the key of this flavor.
    pub fn init(&self) -> Result<PathBuf> {
        let path = self.key_file();
        if path.exists() {
            refuse!("{} exists already. Nothing was changed", path.display());
        }
        if self.names().next().is_some() {
            refuse!(
                "{FILE} has secrets for {}, and a new key cannot open them. Copy the key from a \
                 colleague or the server to {}",
                self.flavor,
                path.display()
            );
        }
        self.write_keys(&path, &[random()?])?;
        Ok(path)
    }

    /// A new key seals every value again. The old one stays for reading until
    /// `retire`. Gives the key file and how many values there are.
    ///
    /// Every value stays readable if this stops half-way: the old key is kept
    /// first, then the new one is written, then the values are saved.
    pub fn rotate(&mut self) -> Result<(PathBuf, usize)> {
        let mut values = Vec::new();
        for name in self.names() {
            values.push((name.to_owned(), self.get(name)?));
        }
        let mut old = vec![self.key()?];
        for key in self.old_keys()? {
            if !old.contains(&key) {
                old.push(key);
            }
        }
        if old.len() > MOST_OLD_KEYS {
            refuse!(
                "{} old keys would be kept for {}. The limit is {MOST_OLD_KEYS}. Run `vector2 \
                 secrets retire` first. Nothing was changed",
                old.len(),
                self.flavor
            );
        }
        let new = random()?;
        let mut sealed = BTreeMap::new();
        for (name, value) in &values {
            sealed.insert(name.clone(), seal(&new, value, &self.context(name))?);
        }
        let path = self.key_file();
        self.write_keys(&self.old_keys_file(), &old)?;
        self.write_keys(&path, &[new])?;
        self.all.insert(self.flavor.clone(), sealed);
        self.save()?;
        Ok((path, values.len()))
    }

    /// Removes the old keys, once every value is sealed with the current one.
    /// Gives how many there were.
    pub fn retire(&self) -> Result<usize> {
        let current = key_id(&self.key()?);
        for (name, sealed) in self.mine() {
            if unpack(sealed).and_then(|(id, _)| id).as_ref() != Some(&current) {
                refuse!(
                    "{name} is still sealed with an older key. Run `vector2 secrets rotate` \
                     first. Nothing was changed"
                );
            }
            // It must open now, before the old keys go.
            self.get(name)?;
        }
        let count = self.old_keys()?.len();
        let path = self.old_keys_file();
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                refuse!("cannot remove {}: {error}", path.display())
            }
            _ => Ok(count),
        }
    }

    pub fn key_file(&self) -> PathBuf {
        match given_key_file() {
            Some(path) => path,
            None => {
                let name = format!(".vector/keys/{}.key", self.flavor);
                self.folder.join(name)
            }
        }
    }

    /// Old keys, next to the current one.
    pub fn old_keys_file(&self) -> PathBuf {
        self.key_file().with_extension("retired")
    }

    pub fn old_keys(&self) -> Result<Vec<Key>> {
        read_keys(&self.old_keys_file()).map(Option::unwrap_or_default)
    }

    fn key(&self) -> Result<Key> {
        let path = self.key_file();
        let flavor = &self.flavor;
        match read_keys(&path)?.as_deref() {
            Some([key]) => Ok(*key),
            Some(_) => refuse!("{} is not a key of Vector2API", path.display()),
            None => refuse!(
                "the key for {flavor} is missing: {}. Make one with `vector2 secrets init \
                 --flavor {flavor}`, or copy the one that your team uses",
                path.display()
            ),
        }
    }

    fn write_keys(&self, path: &Path, keys: &[Key]) -> Result<()> {
        let line = |key: &Key| format!("{KEY_HEAD}{}\n", STANDARD.encode(key));
        let text: String = keys.iter().map(line).collect();
        let folder = match given_key_file() {
            Some(path) => Ok(path),
            None => private_folder(&self.folder, "keys"),
        };
        folder
            .and_then(|_| replace(path, &text, 0o600))
            .map_err(|error| StartupError::new(format!("cannot write {}: {error}", path.display())))
    }

    fn context(&self, name: &str) -> String {
        format!("{}/{name}", self.flavor)
    }

    fn save(&self) -> Result<()> {
        let mut text = String::from(HEAD);
        for flavor in self.flavors() {
            text.push_str(&format!("\n[{flavor}]\n"));
            for (name, sealed) in &self.all[flavor] {
                text.push_str(&format!("\"{name}\" = \"{sealed}\"\n"));
            }
        }
        let path = self.folder.join(FILE);
        // The values are sealed, so a service user with its own key may read it.
        replace(&path, &text, 0o644)
            .map_err(|error| StartupError::new(format!("cannot write {}: {error}", path.display())))
    }
}

/// The key file that a server names. An empty name counts as none.
fn given_key_file() -> Option<PathBuf> {
    let path = env::var_os(KEY_FILE_VARIABLE)?;
    (!path.is_empty()).then(|| path.into())
}

/// The keys of a file, one on each line. None: there is no such file.
fn read_keys(path: &Path) -> Result<Option<Vec<Key>>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => refuse!("cannot read {}: {error}", path.display()),
    };
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let keys: Option<Vec<Key>> = lines
        .map(|line| {
            let key = STANDARD.decode(line.strip_prefix(KEY_HEAD)?).ok()?;
            key.try_into().ok()
        })
        .collect();
    match keys {
        Some(keys) => Ok(Some(keys)),
        None => refuse!("{} is not a key of Vector2API", path.display()),
    }
}

/// A short name for a key. It is a hash, so it shows nothing of the key.
fn key_id(key: &Key) -> String {
    let hash = digest(&SHA256, key);
    hash.as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The key id (None for `v1:`) and the sealed bytes.
fn unpack(sealed: &str) -> Option<(Option<String>, Vec<u8>)> {
    if let Some(body) = sealed.strip_prefix("v1:") {
        return Some((None, STANDARD.decode(body).ok()?));
    }
    let (id, body) = sealed.strip_prefix("v2:")?.split_once(':')?;
    Some((Some(id.into()), STANDARD.decode(body).ok()?))
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    match SystemRandom::new().fill(&mut bytes) {
        Ok(()) => Ok(bytes),
        Err(_) => refuse!("the system gives no random numbers"),
    }
}

fn cipher(key: &Key) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("a key of 32 bytes"))
}

fn seal(key: &Key, text: &str, context: &str) -> Result<String> {
    let nonce = random::<NONCE_LEN>()?;
    let mut data = text.as_bytes().to_vec();
    let sealed = cipher(key).seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(context),
        &mut data,
    );
    if sealed.is_err() {
        refuse!("the value is too long. Nothing was changed");
    }
    let body = STANDARD.encode([&nonce[..], &data].concat());
    Ok(format!("v2:{}:{body}", key_id(key)))
}

fn unseal(key: &Key, sealed: &[u8], context: &str) -> Option<String> {
    let (nonce, data) = sealed.split_at_checked(NONCE_LEN)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut data = data.to_vec();
    let text = cipher(key)
        .open_in_place(nonce, Aad::from(context), &mut data)
        .ok()?;
    String::from_utf8(text.to_vec()).ok()
}
