//! The `[rag]` section of vector.toml.

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::errors::invalid;
use crate::limits::{CHUNK_BYTES, MAX_INPUT, source_id};

/// The sizes of vectors that have a schema step (`store/ddl.rs`).
pub(crate) const DIMENSIONS: [i64; 8] = [256, 384, 512, 768, 1024, 1536, 2000, 3072];
const MAX_SOURCES: usize = 128;
const KEYS: &[&str] = &[
    "database", "profile", "chat_profile", "model", "dimensions", "sources", "chunk_bytes", "overlap_bytes",
    "embed_batch_bytes", "embed_parallel", "job_bytes", "max_input", "language",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RagSettings {
    /// The database entry of the tables; "" is `[db]`.
    pub(crate) database: String,
    /// The `[ai]` profile that makes the vectors.
    pub(crate) profile: String,
    /// The `[ai]` profile that answers.
    pub(crate) chat_profile: String,
    /// The `embedding_model` of `profile`: the gateway does not tell it.
    pub(crate) model: String,
    pub(crate) dimensions: usize,
    pub(crate) sources: Vec<String>,
    pub(crate) chunk_bytes: usize,
    pub(crate) overlap_bytes: usize,
    pub(crate) embed_batch_bytes: usize,
    pub(crate) embed_parallel: usize,
    /// A text over this goes to the jobs module, when the app uses it.
    pub(crate) job_bytes: usize,
    /// The `max_input` of the chat profile: the gateway does not tell it.
    pub(crate) max_input: usize,
    /// The text search configuration of PostgreSQL for the search by words.
    pub(crate) language: String,
}

fn text(key: &str, value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) if !text.contains('\0') && text.len() <= 200 => Ok(text),
        _ => Err(invalid(format!("[rag] {key} must be a text of at most 200 bytes"))),
    }
}

fn number(key: &str, value: &Val, low: usize, high: usize) -> Result<usize, Error> {
    match value {
        Val::Int(found) => usize::try_from(*found).ok().filter(|found| (low..=high).contains(found)),
        _ => None,
    }
    .ok_or_else(|| invalid(format!("[rag] {key} must be a whole number from {low} to {high}")))
}

/// The name goes into the text of a schema step, so only a plain identifier is taken.
fn language_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=40).contains(&bytes.len())
        && !bytes[0].is_ascii_digit()
        && bytes.iter().all(|&byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

impl RagSettings {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self {
            database: String::new(),
            profile: String::new(),
            chat_profile: String::new(),
            model: String::new(),
            dimensions: 0,
            sources: Vec::new(),
            chunk_bytes: 2000,
            overlap_bytes: 200,
            embed_batch_bytes: 8000,
            embed_parallel: 2,
            job_bytes: 32 * 1024,
            max_input: 8192,
            language: "simple".to_owned(),
        };
        for (key, value) in pairs {
            if value == Val::Null {
                continue;
            }
            let key = key.as_str();
            match key {
                // The engine sets these two for every module.
                "folder" | "flavor" => {}
                "database" => made.database = text(key, value)?,
                "profile" => made.profile = text(key, value)?,
                "chat_profile" => made.chat_profile = text(key, value)?,
                "model" => made.model = text(key, value)?,
                "dimensions" => made.dimensions = number(key, &value, 1, 4000)?,
                "sources" => made.sources = settings::texts("rag", "sources", value)?,
                "chunk_bytes" => made.chunk_bytes = number(key, &value, 64, CHUNK_BYTES)?,
                "overlap_bytes" => made.overlap_bytes = number(key, &value, 0, CHUNK_BYTES / 2)?,
                "embed_batch_bytes" => made.embed_batch_bytes = number(key, &value, 256, 262_144)?,
                "embed_parallel" => made.embed_parallel = number(key, &value, 1, 16)?,
                "job_bytes" => made.job_bytes = number(key, &value, 0, 1024 * 1024)?,
                "max_input" => made.max_input = number(key, &value, 512, MAX_INPUT)?,
                "language" => made.language = text(key, value)?,
                _ => return Err(settings::unknown("rag", key, KEYS)),
            }
        }
        made.check()?;
        Ok(made)
    }

    fn check(&self) -> Result<(), Error> {
        if !language_name(&self.language) {
            return Err(invalid(
                "[rag] language is the name of a text search configuration of PostgreSQL, such as \"simple\" or \
                 \"english\": 1 to 40 small letters, digits and _",
            ));
        }
        if self.model.is_empty() {
            return Err(invalid("[rag] needs model: write the embedding_model of the [ai] profile that makes the vectors"));
        }
        if !DIMENSIONS.iter().any(|&size| usize::try_from(size) == Ok(self.dimensions)) {
            return Err(invalid(format!("[rag] needs dimensions, the size of the vectors of the model: one of {DIMENSIONS:?}")));
        }
        if self.sources.is_empty() || self.sources.len() > MAX_SOURCES || !self.sources.iter().all(|one| source_id(one)) {
            return Err(invalid("[rag] needs sources: 1 to 128 lowercase ids, such as sources = [\"manuals\"]"));
        }
        if self.overlap_bytes > self.chunk_bytes / 2 {
            return Err(invalid("[rag] overlap_bytes must be at most half of chunk_bytes"));
        }
        if self.embed_batch_bytes < self.chunk_bytes + 48 {
            return Err(invalid("[rag] embed_batch_bytes must be at least chunk_bytes plus 48, so that one chunk fits"));
        }
        Ok(())
    }
}

impl Settings for RagSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let wrong = || invalid("[rag] must be a table of keys and values");
        let Val::List(items) = args.to_val() else { return Err(wrong()) };
        let mut pairs = Vec::with_capacity(items.len());
        for item in items {
            let pair = match item {
                Val::List(pair) => <[Val; 2]>::try_from(pair).ok(),
                _ => None,
            };
            match pair {
                Some([Val::Text(key), value]) => pairs.push((key, value)),
                _ => return Err(wrong()),
            }
        }
        Self::from_pairs(pairs)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn pairs(more: &[(&str, Val)]) -> Vec<(String, Val)> {
        let mut all = vec![
            ("model".to_owned(), Val::from("m")),
            ("dimensions".to_owned(), Val::Int(768)),
            ("sources".to_owned(), Val::list([Val::from("manuals")])),
        ];
        all.extend(more.iter().map(|(key, value)| ((*key).to_owned(), value.clone())));
        all
    }

    #[test]
    fn what_is_needed_and_what_is_wrong_are_said() {
        assert!(RagSettings::from_pairs(pairs(&[("folder", Val::from("/app"))])).is_ok());
        for wrong in [
            ("modle", Val::from("m")),
            ("dimensions", Val::Int(100)),
            ("sources", Val::list([Val::from("A")])),
            ("sources", Val::list([])),
            ("overlap_bytes", Val::Int(1500)),
            ("embed_batch_bytes", Val::Int(2000)),
            ("language", Val::from("simple'; DROP TABLE x")),
            ("language", Val::from("1a")),
        ] {
            assert!(RagSettings::from_pairs(pairs(std::slice::from_ref(&wrong))).is_err(), "{wrong:?}");
        }
        assert!(RagSettings::from_pairs(Vec::new()).is_err());
    }
}
