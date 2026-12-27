//! Language selection for HTTP answers and handler arguments.

use std::sync::Arc;

use http::header::{ACCEPT_LANGUAGE, CONTENT_ENCODING, CONTENT_LANGUAGE, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG};
use http::{HeaderMap, HeaderValue};
use serde_json::Value;
use v2_core::Response;
use v2_security::add_vary;

const MAX_HEADER: usize = 512;
const MAX_TAG: usize = 64;
const MAX_LOCALES: usize = 64;
const MAX_CODE: usize = 128;
const MAX_MESSAGE: usize = 4096;
const MAX_ERROR_BODY: usize = 64 * 1024;

/// An immutable catalog. Both lookups run on the network thread and must not wait.
pub trait LanguageCatalog: Send + Sync + 'static {
    /// The language that fits this bounded, nonempty Accept-Language value.
    fn choose(&self, accept: &str) -> Option<String>;

    /// The localized message for this error code, when one is declared.
    fn message(&self, tag: &str, code: &str) -> Option<String>;

    /// The localized message of one entry of `fields`, by the name of its rule
    /// and, where the rule has one, its number.
    fn rule(&self, tag: &str, rule: &str, limit: Option<&str>) -> Option<String>;
}

struct Locale {
    tag: Arc<str>,
    header: HeaderValue,
}

/// The application's installed languages, with the fallback first.
pub struct Languages {
    locales: Box<[Locale]>,
    catalog: Arc<dyn LanguageCatalog>,
}

impl Languages {
    /// Checks the catalog's advertised language tags before serving.
    pub fn new(tags: Vec<String>, catalog: Arc<dyn LanguageCatalog>) -> Option<Self> {
        if !(1..=MAX_LOCALES).contains(&tags.len()) {
            return None;
        }
        let mut locales: Vec<Locale> = Vec::with_capacity(tags.len());
        for tag in tags {
            if !valid_tag(&tag) || locales.iter().any(|locale| locale.tag.eq_ignore_ascii_case(&tag)) {
                return None;
            }
            let header = HeaderValue::from_str(&tag).ok()?;
            locales.push(Locale { tag: tag.into(), header });
        }
        Some(Self { locales: locales.into_boxed_slice(), catalog })
    }

    /// Whether an answer may depend on Accept-Language.
    pub fn varies(&self) -> bool {
        self.locales.len() > 1
    }

    /// The tag of a language that `chosen` gave.
    pub fn tag(&self, language: usize) -> Arc<str> {
        self.locales[language].tag.clone()
    }

    /// The language for this request. A single language never reads the header.
    pub fn chosen(&self, headers: &HeaderMap) -> usize {
        self.lookup(self.wanted(headers).as_ref())
    }

    /// What the client asks for, kept until an answer needs it. No choice yet.
    pub(super) fn wanted(&self, headers: &HeaderMap) -> Option<HeaderValue> {
        if !self.varies() {
            return None;
        }
        let all = headers.get_all(ACCEPT_LANGUAGE);
        let mut lines = all.iter();
        let first = lines.next().filter(|line| line.len() <= MAX_HEADER)?;
        let Some(second) = lines.next() else {
            return Some(first.clone());
        };
        // Repeated lines are one list. Never pass an oversized or truncated list.
        let mut joined = Vec::with_capacity(MAX_HEADER);
        joined.extend_from_slice(first.as_bytes());
        for line in std::iter::once(second).chain(lines) {
            if joined.len() + 1 + line.len() > MAX_HEADER {
                return None;
            }
            joined.push(b',');
            joined.extend_from_slice(line.as_bytes());
        }
        HeaderValue::from_bytes(&joined).ok()
    }

    fn lookup(&self, wanted: Option<&HeaderValue>) -> usize {
        let Some(accept) = wanted.and_then(|line| line.to_str().ok()) else {
            return 0;
        };
        if accept.trim().is_empty() {
            return 0;
        }
        self.catalog.choose(accept).and_then(|tag| {
            self.locales.iter().position(|locale| locale.tag.eq_ignore_ascii_case(&tag))
        }).unwrap_or(0)
    }

    /// Names the language of an answer whose handler took one. An error is named
    /// by `finish`, with the language of its message.
    pub fn label(&self, language: usize, response: &mut Response) {
        if !failed(response) {
            self.name(language, response);
        }
    }

    fn name(&self, language: usize, response: &mut Response) {
        if self.varies() {
            add_vary(&mut response.headers, "accept-language", HeaderValue::from_static("Accept-Language"));
        }
        if !response.headers.iter().any(|(name, _)| *name == CONTENT_LANGUAGE) {
            response.headers.push((CONTENT_LANGUAGE, self.locales[language].header.clone()));
        }
    }

    /// Translates the message of an error. Any other answer stays as it is: an
    /// image or a list of numbers has no language.
    pub(super) fn finish(&self, wanted: Option<&HeaderValue>, response: &mut Response) {
        if !failed(response) || response.headers.iter().any(|(name, _)| *name == CONTENT_LANGUAGE) {
            return;
        }
        if let Some(language) = self.translate(wanted, response) {
            self.name(language, response);
        }
    }

    fn translate(&self, wanted: Option<&HeaderValue>, response: &mut Response) -> Option<usize> {
        if response.parts.is_some()
            || response.body.len() > MAX_ERROR_BODY
            || response.headers.iter().any(|(name, _)| *name == CONTENT_ENCODING || *name == CONTENT_RANGE)
        {
            return None;
        }
        let content_type = response.headers.iter().find(|(name, _)| *name == CONTENT_TYPE)?.1.to_str().ok()?;
        let media = content_type.split(';').next()?.trim();
        let problem = media.eq_ignore_ascii_case("application/problem+json");
        if !problem && !media.eq_ignore_ascii_case("application/json") {
            return None;
        }
        let mut value: Value = serde_json::from_slice(&response.body).ok()?;
        let (map, field) = if problem {
            (value.as_object_mut()?, "detail")
        } else {
            (value.get_mut("error")?.as_object_mut()?, "message")
        };
        let code = map.get("code")?.as_str()?;
        if code.is_empty() || code.len() > MAX_CODE {
            return None;
        }
        let chosen = self.lookup(wanted);
        let mut changed = false;
        let mut found = self.translation(chosen, |tag| self.catalog.message(tag, code)).map(
            |(locale, text)| {
                changed |= replace(map, field, text);
                locale
            },
        );
        // The entries of `fields` are translated by their rule, also when the
        // code has no translation of its own.
        if let Some(Value::Array(entries)) = map.get_mut("fields") {
            for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
                let Some(rule) = entry.get("rule").and_then(Value::as_str) else {
                    continue;
                };
                let limit = entry.get("limit").map(Value::to_string);
                let ask = |tag: &str| self.catalog.rule(tag, rule, limit.as_deref());
                if let Some((locale, text)) = self.translation(chosen, ask) {
                    changed |= replace(entry, "message", text);
                    found.get_or_insert(locale);
                }
            }
        }
        if changed {
            response.body = serde_json::to_vec(&value).ok()?.into();
            // These describe the original bytes. Compression runs after localization.
            response.headers.retain(|(name, _)| *name != CONTENT_LENGTH && *name != ETAG);
        }
        // Framework errors without an override use the app's fallback language.
        Some(found.unwrap_or(0))
    }

    /// The text of the chosen language, or of the fallback.
    fn translation(&self, chosen: usize, ask: impl Fn(&str) -> Option<String>) -> Option<(usize, String)> {
        let message = |locale: usize| {
            ask(&self.locales[locale].tag)
                .filter(|text| text.len() <= MAX_MESSAGE)
                .map(|text| (locale, text))
        };
        message(chosen).or_else(|| if chosen == 0 { None } else { message(0) })
    }
}

/// Whether the text is another one than before.
fn replace(map: &mut serde_json::Map<String, Value>, field: &str, text: String) -> bool {
    let differs = map.get(field).and_then(Value::as_str) != Some(&text);
    if differs {
        map.insert(field.into(), Value::String(text));
    }
    differs
}

fn failed(response: &Response) -> bool {
    response.status.is_client_error() || response.status.is_server_error()
}

fn valid_tag(tag: &str) -> bool {
    if tag.len() > MAX_TAG {
        return false;
    }
    let mut parts = tag.split('-');
    parts.next().is_some_and(|head| {
        (2..=8).contains(&head.len()) && head.bytes().all(|byte| byte.is_ascii_alphabetic())
    }) && parts.all(|part| {
        (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

#[path = "languages_tests.rs"]
#[cfg(test)]
mod tests;
