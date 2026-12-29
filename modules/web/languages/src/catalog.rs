//! Loads and checks the app's message catalogs once, before serving requests.

mod template;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use toml::{Table, Value};

use self::template::{MAX_FIELDS, Message, field_name};

const MAX_LANGUAGES: usize = 32;
const MAX_CATALOG: u64 = 256 * 1024;
const MAX_KEYS: usize = 512;
const MAX_DEPTH: usize = 8;
const MAX_NAME: usize = 64;
const MAX_HEADER: usize = 512;
const MAX_RANGES: usize = 16;

type Messages = BTreeMap<String, Message>;
type Declarations<'a> = BTreeMap<&'a str, Vec<&'a str>>;

pub(crate) struct Catalog {
    tags: Vec<String>,
    messages: Vec<Messages>,
}

impl Catalog {
    pub(crate) fn load(folder: &Path, fallback: &str, languages: &[String], keys: &[String]) -> Result<Self, String> {
        if languages.len() > MAX_LANGUAGES || !language_tag(fallback) {
            return Err("locales: check the fallback language tag and limit the list to 32 languages".into());
        }
        let mut tags = Vec::with_capacity(languages.len() + 1);
        tags.push(fallback.to_owned());
        let mut has_fallback = false;
        for tag in languages {
            if !language_tag(tag) {
                return Err("locales: use language tags such as en or pt-BR".into());
            }
            if tag.eq_ignore_ascii_case(fallback) && !has_fallback {
                has_fallback = true;
                continue;
            }
            if tags.iter().any(|known| known.eq_ignore_ascii_case(tag)) || tags.len() == MAX_LANGUAGES {
                return Err("locales: remove duplicate language tags and limit the list to 32 languages".into());
            }
            tags.push(tag.clone());
        }
        let declarations = declarations(keys)?;
        let folder = folder.join("locales");
        let mut messages = Vec::with_capacity(tags.len());
        for tag in &tags {
            let table = read_table(&folder, tag)?;
            let mut entries = Messages::new();
            collect(table, &declarations, &mut entries, "", 1).map_err(|error| format!("locales/{tag}.toml: {error}"))?;
            for &key in declarations.keys() {
                let message = entries.get(key).ok_or_else(|| format!("locales/{tag}.toml: add the missing message {key}"))?;
                if let Some(first) = messages.first().and_then(|table: &Messages| table.get(key))
                    && first.is_plural() != message.is_plural()
                {
                    return Err(format!("locales/{tag}.toml: use the same plural form for {key} as the fallback catalog"));
                }
            }
            messages.push(entries);
        }
        Ok(Self { tags, messages })
    }

    pub(crate) fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Best available match by quality, preserving header order for ties.
    pub(crate) fn choose(&self, accept: &str) -> &str {
        if self.tags.len() == 1 || accept.len() > MAX_HEADER {
            return &self.tags[0];
        }
        let mut selected = 0;
        let mut best = 0.0;
        for part in accept.split(',').take(MAX_RANGES) {
            let (tag, rest) = part.split_once(';').unwrap_or((part, ""));
            let tag = tag.trim();
            let quality = match rest.trim().strip_prefix("q=") {
                Some(raw) => match raw.trim().parse::<f64>() {
                    Ok(quality) => quality,
                    Err(_) => continue,
                },
                None => 1.0,
            };
            if !(quality > best && quality <= 1.0) {
                continue;
            }
            let index = if tag == "*" { Some(0) } else { self.lookup(tag) };
            if let Some(index) = index {
                selected = index;
                best = quality;
            }
        }
        &self.tags[selected]
    }

    pub(crate) fn text(&self, tag: &str, key: &str, values: &[(String, String)]) -> Result<String, String> {
        let index = self.lookup(tag).unwrap_or(0);
        let message = self.messages[index].get(key).ok_or("there is no such message")?;
        message.render(values)
    }

    fn lookup(&self, tag: &str) -> Option<usize> {
        if tag.len() > MAX_NAME {
            return None;
        }
        let exact = |tag: &str| self.tags.iter().position(|known| known.eq_ignore_ascii_case(tag));
        exact(tag).or_else(|| tag.split_once('-').and_then(|(base, _)| exact(base)))
    }
}

fn language_tag(tag: &str) -> bool {
    if tag.len() > MAX_NAME {
        return false;
    }
    let mut parts = tag.split('-');
    let Some(first) = parts.next() else { return false };
    (2..=3).contains(&first.len()) && first.bytes().all(|byte| byte.is_ascii_lowercase())
        && parts.all(|part| (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn key_part(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME
        && name.bytes().enumerate().all(|(index, byte)| {
            byte == b'_' || byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit()
        })
}

fn error_code(code: &str) -> bool {
    code.strip_prefix("E_").is_some_and(|name| {
        name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            && name.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

fn declarations(keys: &[String]) -> Result<Declarations<'_>, String> {
    if keys.len() > MAX_KEYS {
        return Err("locales: declare at most 512 message keys".into());
    }
    let mut found = BTreeMap::new();
    for item in keys {
        let (key, fields) = match item.split_once('(') {
            Some((key, tail)) => (key, tail.strip_suffix(')').ok_or("locales: close the placeholder list with )")?),
            None => (item.as_str(), ""),
        };
        if key.split('.').count() > MAX_DEPTH || !key.split('.').all(key_part) {
            return Err("locales: use plain dotted message keys with at most eight parts".into());
        }
        if let Some(code) = key.strip_prefix("error.") {
            // `error.rule.min_length(limit)` is one rule of the entries of `fields`.
            let allowed = match code.strip_prefix("rule.") {
                Some(rule) => key_part(rule) && matches!(fields, "" | "limit"),
                None => error_code(code) && !item.contains('('),
            };
            if !allowed {
                return Err("locales: declare errors as error.E_CODE without placeholders, \
                            or error.rule.NAME with or without (limit)".into());
            }
        }
        let mut names = Vec::new();
        if !fields.is_empty() {
            for field in fields.split(',').map(str::trim) {
                if !field_name(field) || names.contains(&field) || names.len() == MAX_FIELDS {
                    return Err(format!("locales: {key} needs unique plain placeholder names (at most 16)"));
                }
                names.push(field);
            }
        }
        if found.insert(key, names).is_some() {
            return Err(format!("locales: declare {key} once"));
        }
    }
    Ok(found)
}

fn read_table(folder: &Path, tag: &str) -> Result<Table, String> {
    let path = folder.join(format!("{tag}.toml"));
    let read_error = |error: io::Error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("locales/{tag}.toml: add the missing catalog file")
        } else {
            format!("locales/{tag}.toml: make the catalog file readable")
        }
    };
    let metadata = fs::metadata(&path).map_err(read_error)?;
    if !metadata.is_file() || metadata.len() > MAX_CATALOG {
        return Err(format!("locales/{tag}.toml: use a catalog file of at most 256 KiB"));
    }
    let mut text = Vec::new();
    File::open(path).map_err(read_error)?.take(MAX_CATALOG + 1).read_to_end(&mut text).map_err(read_error)?;
    if text.len() as u64 > MAX_CATALOG {
        return Err(format!("locales/{tag}.toml: use a catalog file of at most 256 KiB"));
    }
    let text = std::str::from_utf8(&text).map_err(|_| format!("locales/{tag}.toml: save the catalog as UTF-8"))?;
    text.parse().map_err(|_| format!("locales/{tag}.toml: fix the invalid TOML"))
}

fn collect(
    table: Table, declared: &Declarations<'_>, messages: &mut Messages, prefix: &str, depth: usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("use at most eight parts in a message key".into());
    }
    for (name, value) in table {
        if !key_part(&name) {
            return Err("use plain names for message keys and sections".into());
        }
        let key = format!("{prefix}{name}");
        if let Some(fields) = declared.get(key.as_str()) {
            let message = Message::compile(value, fields).map_err(|error| format!("{key}: {error}"))?;
            messages.insert(key, message);
        } else if let Value::Table(child) = value && !child.is_empty() {
            collect(child, declared, messages, &format!("{key}."), depth + 1)?;
        } else {
            return Err(format!("declare the catalog message {key}"));
        }
    }
    Ok(())
}
