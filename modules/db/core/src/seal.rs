//! Encrypted fields: AES-256-GCM with a random nonce. The tenant, the table, the
//! field and the key of the row are bound in, so a value that is copied to
//! another place does not open. No value and no key ever stands in an error.
//!
//! A stored value is `v2e1.` and base64url of: the number of the key (4 bytes),
//! the nonce (12 bytes), the sealed text with its tag.

use std::sync::Arc;

use ring::{aead, digest, hmac};
use v2_schema::base64url;

use crate::datum::Datum;
use crate::driver::Fault;
use crate::model::{Kind, Model, FieldId};
use crate::program::Hidden;

const PREFIX: &str = "v2e1.";
const ID: usize = 4;
const NONCE: usize = 12;
/// The most keys: the current one and the old ones.
const MOST_KEYS: usize = 8;

/// One encrypted field, as a plan names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub table: Box<str>,
    pub field: Box<str>,
    /// The model has a tenant, which is bound in.
    pub tenant: bool,
    /// The key of the row is a UUID, which is bound in lower case.
    pub uuid: bool,
}

impl Column {
    /// The column of a field of a model.
    #[must_use]
    pub fn of(model: &Model, field: FieldId) -> Arc<Self> {
        Arc::new(Self {
            table: model.table.clone(),
            field: model.field(field).name.clone(),
            tenant: model.tenant.is_some(),
            uuid: model.field(model.key).kind == Kind::Uuid,
        })
    }
}

struct Key {
    /// The number of the key, made from the key itself.
    id: [u8; ID],
    cipher: aead::LessSafeKey,
    search: hmac::Key,
    cursor: aead::LessSafeKey,
}

/// `encryption_key` and `old_encryption_keys` among the settings of an entry.
#[must_use]
pub fn from_pairs(pairs: &[(String, String)]) -> Option<(String, Option<String>)> {
    let get = |name: &str| pairs.iter().find(|(key, value)| key == name && !value.is_empty()).map(|(_, value)| value.clone());
    let current = get("encryption_key");
    let old = get("old_encryption_keys");
    // Old keys without a current one are a mistake that the empty text names.
    current.map(|current| (current, old.clone())).or_else(|| old.map(|old| (String::new(), Some(old))))
}

/// The keys of one database entry: the current one first, then the old ones.
pub struct Keys {
    list: Vec<Key>,
    /// The database entry, which a sealed cursor is bound to.
    pub(crate) entry: Arc<str>,
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Keys({})", self.list.len())
    }
}

impl Keys {
    /// `current` is `encryption_key`, `old` is `old_encryption_keys` with commas
    /// between. Each is 32 random bytes in base64.
    ///
    /// # Errors
    /// The text says which setting is wrong. It never holds the key.
    pub fn parse(current: &str, old: Option<&str>) -> Result<Self, String> {
        let mut list = vec![key(current, "encryption_key")?];
        for text in old.unwrap_or("").split(',').map(str::trim).filter(|text| !text.is_empty()) {
            list.push(key(text, "old_encryption_keys")?);
        }
        if list.len() > MOST_KEYS {
            return Err(format!("old_encryption_keys has too many keys; turn the key and keep at most {}", MOST_KEYS - 1));
        }
        Ok(Self { list, entry: "".into() })
    }

    /// A value sealed for its place, with the current key.
    ///
    /// # Errors
    /// The value is not a text, or the system gave no random bytes.
    pub fn seal(&self, column: &Column, tenant: &Datum, row: &Datum, value: &Datum) -> Result<Datum, Fault> {
        let text = match value {
            Datum::Null => return Ok(Datum::Null),
            Datum::Text(text) => text,
            _ => return Err(Fault::Form(format!("the field \"{}\" takes a text", column.field))),
        };
        let current = self.list.first().ok_or_else(|| Fault::Broken("there is no key".into()))?;
        let mut nonce = [0u8; NONCE];
        getrandom::fill(&mut nonce).map_err(|_| Fault::Broken("the system gave no random bytes".into()))?;
        let mut sealed = text.as_bytes().to_vec();
        current
            .cipher
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(bound(column, tenant, Some(row))?),
                &mut sealed,
            )
            .map_err(|_| Fault::Form(format!("the text of \"{}\" is too long to seal", column.field)))?;
        let mut all = Vec::with_capacity(ID + NONCE + sealed.len());
        all.extend_from_slice(&current.id);
        all.extend_from_slice(&nonce);
        all.append(&mut sealed);
        let mut out = PREFIX.as_bytes().to_vec();
        base64url::encode_into(&mut out, &all);
        // Only ASCII went in.
        Ok(Datum::Text(String::from_utf8_lossy(&out).as_ref().into()))
    }

    /// The text of a stored value.
    ///
    /// # Errors
    /// Another key, or the value was moved or changed.
    pub fn open(&self, column: &Column, tenant: &Datum, row: &Datum, stored: &Datum) -> Result<Datum, Fault> {
        let fails = || {
            Fault::Broken(format!(
                "the encrypted field \"{}\" of table \"{}\" does not open: another key, or the value was moved, changed \
                 or stored before the field was encrypted",
                column.field, column.table
            ))
        };
        let text = match stored {
            Datum::Null => return Ok(Datum::Null),
            Datum::Text(text) => text,
            _ => return Err(fails()),
        };
        let mut all = text.strip_prefix(PREFIX).and_then(base64url::decode).ok_or_else(fails)?;
        if all.len() < ID + NONCE {
            return Err(fails());
        }
        let key = self.list.iter().find(|key| all.starts_with(&key.id)).ok_or_else(fails)?;
        let nonce = <[u8; NONCE]>::try_from(&all[ID..ID + NONCE]).map_err(|_| fails())?;
        let plain = key
            .cipher
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(bound(column, tenant, Some(row))?),
                &mut all[ID + NONCE..],
            )
            .map_err(|_| fails())?;
        std::str::from_utf8(plain).map(|text| Datum::Text(text.into())).map_err(|_| fails())
    }

    /// The values of a page cursor, sealed for its page, with the current key.
    ///
    /// # Errors
    /// The system gave no random bytes.
    pub(crate) fn seal_cursor(&self, hidden: &Hidden, tenant: &Datum, values: &[u8]) -> Result<Vec<u8>, Fault> {
        let broken = || Fault::Broken("the cursor could not be sealed".into());
        let current = self.list.first().ok_or_else(broken)?;
        let mut nonce = [0u8; NONCE];
        getrandom::fill(&mut nonce).map_err(|_| Fault::Broken("the system gave no random bytes".into()))?;
        let mut sealed = values.to_vec();
        current
            .cursor
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(self.page_of(hidden, tenant).ok_or_else(broken)?),
                &mut sealed,
            )
            .map_err(|_| broken())?;
        let mut all = Vec::with_capacity(ID + NONCE + sealed.len());
        all.extend_from_slice(&current.id);
        all.extend_from_slice(&nonce);
        all.append(&mut sealed);
        Ok(all)
    }

    /// The values of a sealed cursor. None for every text that is not a cursor of
    /// this page: the client learns nothing from the reason.
    pub(crate) fn open_cursor(&self, hidden: &Hidden, tenant: &Datum, mut all: Vec<u8>) -> Option<Vec<u8>> {
        if all.len() < ID + NONCE {
            return None;
        }
        let key = self.list.iter().find(|key| all.starts_with(&key.id))?;
        let nonce = <[u8; NONCE]>::try_from(&all[ID..ID + NONCE]).ok()?;
        let aad = aead::Aad::from(self.page_of(hidden, tenant)?);
        let plain = key.cursor.open_in_place(aead::Nonce::assume_unique_for_key(nonce), aad, &mut all[ID + NONCE..]);
        plain.ok().map(|plain| plain.to_vec())
    }

    fn page_of(&self, hidden: &Hidden, tenant: &Datum) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(128);
        part(&mut out, self.entry.as_bytes());
        part(&mut out, &hidden.page);
        match tenant {
            _ if !hidden.tenant => part(&mut out, b"-"),
            Datum::Text(text) => part(&mut out, format!("t{text}").as_bytes()),
            Datum::Int(number) => part(&mut out, format!("i{number}").as_bytes()),
            _ => return None,
        }
        Some(out)
    }

    /// Whether the value is sealed with the current key.
    #[must_use]
    pub fn is_current(&self, stored: &str) -> bool {
        let id = stored.strip_prefix(PREFIX).and_then(base64url::decode);
        id.zip(self.list.first()).is_some_and(|(all, key)| all.starts_with(&key.id))
    }

    /// The keyed hash of a value for equality, with the current key.
    ///
    /// # Errors
    /// The value is not a text.
    pub fn blind(&self, column: &Column, tenant: &Datum, value: &Datum) -> Result<Datum, Fault> {
        let current = self.list.first().ok_or_else(|| Fault::Broken("there is no key".into()))?;
        hash(current, column, tenant, value)
    }

    /// The hash of a value with every key: a row that was not turned yet is found.
    ///
    /// # Errors
    /// As [`Keys::blind`].
    pub fn blind_all(&self, column: &Column, tenant: &Datum, value: &Datum) -> Result<Vec<Datum>, Fault> {
        // No hash stands for None, and `!=` of no hash would pick every row.
        if value.is_null() {
            return Err(Fault::Form(format!(
                "the encrypted field \"{}\" cannot be compared with None given as an argument; write None itself, or optional(...)",
                column.field
            )));
        }
        self.list.iter().map(|key| hash(key, column, tenant, value)).collect()
    }
}

fn hash(key: &Key, column: &Column, tenant: &Datum, value: &Datum) -> Result<Datum, Fault> {
    let text = match value {
        Datum::Null => return Ok(Datum::Null),
        Datum::Text(text) => text,
        _ => return Err(Fault::Form(format!("the field \"{}\" takes a text", column.field))),
    };
    let mut data = bound(column, tenant, None)?;
    part(&mut data, text.as_bytes());
    let mut out = Vec::with_capacity(44);
    base64url::encode_into(&mut out, hmac::sign(&key.search, &data).as_ref());
    Ok(Datum::Text(String::from_utf8_lossy(&out).as_ref().into()))
}

/// One part with its length before it, so no two lists of parts read alike.
pub(crate) fn part(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn bound(column: &Column, tenant: &Datum, row: Option<&Datum>) -> Result<Vec<u8>, Fault> {
    let mut out = Vec::with_capacity(128);
    match tenant {
        _ if !column.tenant => part(&mut out, b"-"),
        Datum::Text(text) => part(&mut out, format!("t{text}").as_bytes()),
        Datum::Int(number) => part(&mut out, format!("i{number}").as_bytes()),
        _ => return Err(Fault::Broken("an encrypted field of a tenant model needs the tenant".into())),
    }
    part(&mut out, column.table.as_bytes());
    part(&mut out, column.field.as_bytes());
    match row {
        None => {}
        Some(Datum::Text(text)) if column.uuid => part(&mut out, one_spelling(text).as_bytes()),
        Some(Datum::Text(text)) => part(&mut out, text.as_bytes()),
        Some(Datum::Int(number)) => part(&mut out, number.to_string().as_bytes()),
        Some(_) => return Err(Fault::Broken("an encrypted field needs the key of its row".into())),
    }
    Ok(out)
}

/// A UUID as the database gives it back: small letters and four hyphens. A client
/// may write it without them or in braces, and PostgreSQL finds the row either way.
fn one_spelling(text: &str) -> String {
    let mut out = String::with_capacity(36);
    for found in text.chars().filter(|c| !matches!(c, '-' | '{' | '}')) {
        if !found.is_ascii_hexdigit() || out.len() >= 36 {
            return text.to_ascii_lowercase();
        }
        if matches!(out.len(), 8 | 13 | 18 | 23) {
            out.push('-');
        }
        out.push(found.to_ascii_lowercase());
    }
    match out.len() {
        36 => out,
        _ => text.to_ascii_lowercase(),
    }
}

fn key(text: &str, setting: &str) -> Result<Key, String> {
    let url: String = text.trim().chars().map(|c| match c { '+' => '-', '/' => '_', other => other }).collect();
    let raw = base64url::decode(&url).filter(|raw| raw.len() == 32).ok_or_else(|| {
        format!(
            "{setting} is 32 random bytes in base64. Make one with `openssl rand -base64 32` and store it with \
             `vector2 secrets set`"
        )
    })?;
    let master = hmac::Key::new(hmac::HMAC_SHA256, &raw);
    // One key for each use.
    let sealing = hmac::sign(&master, b"vector2 field sealing");
    let search = hmac::sign(&master, b"vector2 field search");
    let cursor = hmac::sign(&master, b"vector2 page cursor");
    let cursor = aead::UnboundKey::new(&aead::AES_256_GCM, cursor.as_ref()).map_err(|_| format!("{setting} cannot be used"))?;
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, sealing.as_ref()).map_err(|_| format!("{setting} cannot be used"))?;
    let number = digest::digest(&digest::SHA256, hmac::sign(&master, b"vector2 key number").as_ref());
    let mut id = [0u8; ID];
    id.copy_from_slice(&number.as_ref()[..ID]);
    Ok(Key { id, cipher: aead::LessSafeKey::new(unbound), search: hmac::Key::new(hmac::HMAC_SHA256, search.as_ref()), cursor: aead::LessSafeKey::new(cursor) })
}
