//! Reads secrets the way `vector2.config.vault.Vault` does: `secrets.toml`
//! next to `vector.toml`, opened with the key of the flavor from
//! `VECTOR_KEY_FILE` or `.vector/keys/<flavor>.key`, and with the old keys in
//! `<key>.retired` after a rotation.
//!
//! Each value is AES-256-GCM, bound to `<flavor>/<name>`, written as
//! `v2:<key id>:<base64 of nonce, text and tag>` (or `v1:<base64>`).

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};

use crate::manifest::sha256_hex;

pub const FILE: &str = "secrets.toml";
pub const KEY_FILE_VARIABLE: &str = "VECTOR_KEY_FILE";
const KEY_HEAD: &str = "vector-key-1:";

pub struct Vault {
    path: PathBuf,
    flavor: String,
    key_path: PathBuf,
    /// `(name, sealed)` of this flavor.
    values: Vec<(String, String)>,
}

impl Vault {
    /// # Errors
    /// A file that cannot be read, as a message for the person.
    pub fn open(folder: &Path, flavor: &str, key_file: Option<PathBuf>) -> Result<Self, String> {
        let path = folder.join(FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let values = values_of(&text, flavor).map_err(|e| format!("{}: {e}", path.display()))?;
        let key_path = key_file.unwrap_or_else(|| {
            folder
                .join(".vector")
                .join("keys")
                .join(format!("{flavor}.key"))
        });
        Ok(Self {
            path,
            flavor: flavor.into(),
            key_path,
            values,
        })
    }

    /// The value of `name`, such as `database.password`.
    ///
    /// # Errors
    /// When it is not stored, or no key opens it.
    pub fn get(&self, name: &str) -> Result<String, String> {
        let Some((_, sealed)) = self.values.iter().find(|(found, _)| found == name) else {
            return Err(format!(
                "{} has no {name} for {}. Use `vector secrets set {name} --flavor {}`",
                self.path.display(),
                self.flavor,
                self.flavor
            ));
        };
        let cannot = |why: &str| format!("cannot open {name} for {}: {why}", self.flavor);
        let (wanted, data) = unpack(sealed).map_err(cannot)?;
        let mut keys = vec![self.key()?];
        keys.extend(self.retired()?);
        // The key that the value names first.
        keys.sort_by_key(|key| wanted.as_deref() != Some(key_id(key).as_str()));
        let context = format!("{}/{name}", self.flavor);
        keys.iter()
            .find_map(|key| unseal(key, &data, &context))
            .ok_or_else(|| cannot("the key does not fit, or the data was changed"))
    }

    fn key(&self) -> Result<[u8; 32], String> {
        let path = &self.key_path;
        let text = std::fs::read_to_string(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "the key for {} is missing: {}. Copy the one that your team uses, or name it \
                     with {KEY_FILE_VARIABLE}",
                    self.flavor,
                    path.display()
                )
            } else {
                format!("cannot read {}: {e}", path.display())
            }
        })?;
        decode_key(&text).ok_or_else(|| format!("{} is not a key of Vector2API", path.display()))
    }

    fn retired(&self) -> Result<Vec<[u8; 32]>, String> {
        let path = self.key_path.with_extension("retired");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| decode_key(line).ok_or_else(|| format!("{} is damaged", path.display())))
            .collect()
    }
}

/// The values of one flavor in the file that `vector secrets` writes:
/// comments, `[flavor]` tables and `"section.field" = "sealed"` lines.
fn values_of(text: &str, flavor: &str) -> Result<Vec<(String, String)>, String> {
    let mut table: Option<String> = None;
    let mut found = Vec::new();
    let mut tables = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        let wrong = || {
            format!(
                "line {} is not written the way `vector secrets` writes it",
                number + 1
            )
        };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = unquote(name.trim()).ok_or_else(wrong)?;
            if tables.contains(&name) {
                return Err(format!("[{name}] is there twice"));
            }
            tables.push(name.clone());
            table = Some(name);
            continue;
        }
        let (name, value) = line.split_once('=').ok_or_else(wrong)?;
        let (name, value) = (
            unquote(name.trim()).ok_or_else(wrong)?,
            unquote(value.trim()).ok_or_else(wrong)?,
        );
        let Some(table) = &table else {
            return Err(wrong());
        };
        if table == flavor {
            if found.iter().any(|(known, _)| *known == name) {
                return Err(format!("{name} is there twice for {flavor}"));
            }
            found.push((name, value));
        }
    }
    Ok(found)
}

/// `"text"` or a bare key. Only what `vector secrets` writes, so no escapes.
fn unquote(text: &str) -> Option<String> {
    let inner = match text.strip_prefix('"') {
        Some(rest) => rest.strip_suffix('"')?,
        None => text,
    };
    let fine = |c: char| c.is_ascii_alphanumeric() || "_-.:+/=".contains(c);
    (!inner.is_empty() && inner.chars().all(fine)).then(|| inner.to_owned())
}

fn unpack(sealed: &str) -> Result<(Option<String>, Vec<u8>), &'static str> {
    let bad = "it is written in an unknown way";
    let (wanted, body) = if let Some(rest) = sealed.strip_prefix("v2:") {
        let (id, body) = rest.split_once(':').ok_or(bad)?;
        (Some(id.to_owned()), body)
    } else if let Some(body) = sealed.strip_prefix("v1:") {
        (None, body)
    } else {
        return Err(bad);
    };
    Ok((wanted, STANDARD.decode(body).map_err(|_| bad)?))
}

fn decode_key(text: &str) -> Option<[u8; 32]> {
    let body = text.trim().strip_prefix(KEY_HEAD)?;
    STANDARD.decode(body).ok()?.try_into().ok()
}

pub fn key_id(key: &[u8]) -> String {
    sha256_hex(key)[..16].to_owned()
}

fn unseal(key: &[u8; 32], sealed: &[u8], context: &str) -> Option<String> {
    let cipher = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let (nonce, data) = sealed.split_at_checked(NONCE_LEN)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut data = data.to_vec();
    let text = cipher
        .open_in_place(nonce, Aad::from(context), &mut data)
        .ok()?;
    String::from_utf8(text.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use ring::rand::{SecureRandom, SystemRandom};

    use super::*;

    fn seal(key: &[u8; 32], text: &str, context: &str) -> Vec<u8> {
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let cipher = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap());
        let mut data = text.as_bytes().to_vec();
        cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(context),
                &mut data,
            )
            .unwrap();
        [&nonce[..], &data].concat()
    }

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("v2-server-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".vector/keys")).unwrap();
        dir
    }

    fn write_key(path: &Path, key: &[u8; 32]) {
        std::fs::write(path, format!("{KEY_HEAD}{}\n", STANDARD.encode(key))).unwrap();
    }

    #[test]
    fn opens_values_of_its_flavor_with_current_and_retired_keys() {
        let dir = folder("open");
        let (old, new) = ([7u8; 32], [9u8; 32]);
        write_key(&dir.join(".vector/keys/dev.key"), &new);
        write_key(&dir.join(".vector/keys/dev.retired"), &old);
        let a = STANDARD.encode(seal(&new, "secret-a", "dev/database.password"));
        let b = STANDARD.encode(seal(&old, "secret-b", "dev/shop.key"));
        let wrong_place = STANDARD.encode(seal(&new, "moved", "dev/other.name"));
        let file = format!(
            "# Made by `vector secrets`.\n\n[dev]\n\"database.password\" = \"v2:{}:{a}\"\n\
             \"shop.key\" = \"v1:{b}\"\n\"moved.here\" = \"v2:{}:{wrong_place}\"\n\n\
             [release]\n\"database.password\" = \"v1:AAAA\"\n",
            key_id(&new),
            key_id(&new)
        );
        std::fs::write(dir.join(FILE), file).unwrap();
        let vault = Vault::open(&dir, "dev", None).unwrap();
        assert_eq!(vault.get("database.password").unwrap(), "secret-a");
        assert_eq!(vault.get("shop.key").unwrap(), "secret-b");
        assert!(
            vault
                .get("moved.here")
                .unwrap_err()
                .contains("does not fit")
        );
        assert!(
            vault
                .get("nothing.here")
                .unwrap_err()
                .contains("vector secrets set")
        );
        // The release key is missing.
        let release = Vault::open(&dir, "release", None).unwrap();
        assert!(
            release
                .get("database.password")
                .unwrap_err()
                .contains("missing")
        );
        // Another key by name.
        let other = dir.join("other.key");
        write_key(&other, &[1; 32]);
        let named = Vault::open(&dir, "dev", Some(other)).unwrap();
        assert!(named.get("database.password").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refuses_files_it_does_not_know() {
        assert!(values_of("[dev]\nname = \"a b\"\n", "dev").is_err());
        assert!(values_of("\"x.y\" = \"v1:AA\"\n", "dev").is_err());
        assert!(values_of("[dev]\n\"x.y\" = \"v1:AA\"\n\"x.y\" = \"v1:AA\"\n", "dev").is_err());
        assert_eq!(
            values_of("[uat]\n\"x.y\" = \"v1:AA\"\n", "dev").unwrap(),
            vec![]
        );
        assert!(decode_key("vector-key-1:AAAA").is_none());
    }
}
