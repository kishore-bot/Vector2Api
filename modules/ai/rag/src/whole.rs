//! `rag.text/1`: every chunk of one source, in a fixed order, so that a provider
//! can cache the prefix. The text of one version is kept in memory, 4 MiB at most.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use v2_sdk::Error;

use crate::core::Core;
use crate::errors::invalid;
use crate::limits::MAX_SOURCE_DOCUMENTS;
use crate::put::digest;
use crate::quote;
use crate::search::{Citation, Context};
use crate::store::sql;

const MAX_CACHED: usize = 4 * 1024 * 1024;
/// Bytes that the quoting adds for each chunk, counted before any is read.
const PER_CHUNK: i64 = 64;

pub(crate) struct Whole {
    pub(crate) context: Context,
    /// Of the names, versions and dates: any new version changes it.
    pub(crate) digest: String,
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<VecDeque<(String, Arc<Whole>)>>);

impl Cache {
    fn get(&self, key: &str) -> Option<Arc<Whole>> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let at = kept.iter().position(|(seen, _)| seen == key)?;
        let found = kept.remove(at)?;
        let whole = Arc::clone(&found.1);
        kept.push_back(found);
        Some(whole)
    }

    fn keep(&self, key: String, whole: Arc<Whole>) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if whole.context.text.len() > MAX_CACHED || kept.iter().any(|(seen, _)| *seen == key) {
            return;
        }
        kept.push_back((key, whole));
        while kept.iter().map(|(_, one)| one.context.text.len()).sum::<usize>() > MAX_CACHED {
            kept.pop_front();
        }
    }
}

/// The text of this call: quoting can make it longer than the estimate before the read.
fn within(whole: Arc<Whole>, limit: usize) -> Result<Arc<Whole>, Error> {
    if whole.context.text.len() > limit {
        return Err(too_large());
    }
    Ok(whole)
}

fn too_large() -> Error {
    invalid("The RAG source is larger than this call allows. Use @rag for it.")
}

/// One version of the documents, as a text of its own.
fn versions(tenant: &str, source: &str, documents: &[(String, i64, String)]) -> (String, String) {
    let parts: Vec<String> =
        documents.iter().flat_map(|(name, version, dated)| [name.clone(), version.to_string(), dated.clone()]).collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let digest = digest("", 0, source, &parts);
    // The tenant is in the key: one tenant is never answered with another's text.
    (format!("{}:{tenant}{source}:{digest}", tenant.len()), digest)
}

pub(crate) async fn read(core: &Core, tenant: &str, source: &str, limit: usize) -> Result<Arc<Whole>, Error> {
    if !core.settings.sources.iter().any(|one| one == source) {
        return Err(invalid("Use a RAG source ID configured for this application."));
    }
    let most = MAX_SOURCE_DOCUMENTS as i64 + 1;
    let found = core.fixed_run(sql::LIST, None, tenant, &[source.into(), most.into()]).await?;
    if found.rows().len() > MAX_SOURCE_DOCUMENTS {
        return Err(too_large());
    }
    let mut size = 0_i64;
    let mut listed = Vec::with_capacity(found.rows().len());
    for row in found.rows() {
        size += row.get::<i64>(3)? * PER_CHUNK + row.get::<i64>(4)?;
        listed.push((row.get::<String>(0)?, row.get::<i64>(1)?, row.get::<String>(2)?));
    }
    if size > limit as i64 {
        return Err(too_large());
    }
    let (key, version) = versions(tenant, source, &listed);
    if listed.is_empty() {
        let context = Context { text: String::new(), citations: Vec::new() };
        return Ok(Arc::new(Whole { context, digest: version }));
    }
    if let Some(found) = core.cache.get(&key) {
        return within(found, limit);
    }
    let rows = core.fixed_run(sql::WHOLE, None, tenant, &[source.into(), (limit as i64).into()]).await?;
    if rows.rows().is_empty() {
        // It grew after the look above.
        return Err(too_large());
    }
    let mut text = String::from(quote::HEADING);
    let mut citations = Vec::with_capacity(rows.rows().len());
    let mut read: Vec<(String, i64, String)> = Vec::new();
    for row in rows.rows() {
        let (document, version, dated) =
            (row.get::<String>(0)?, row.get::<i64>(1)?, row.get::<String>(2)?);
        if read.last().is_none_or(|last| last.0 != document) {
            read.push((document.clone(), version, dated.clone()));
        }
        text.push_str(&quote::entry(citations.len() + 1, &row.get::<String>(4)?));
        citations.push(Citation { document, index: row.get(3)?, source: source.to_owned(), version, dated });
    }
    if text.len() > limit {
        return Err(too_large());
    }
    // What was read is what the key says, also when a document changed meanwhile.
    let (key, digest) = versions(tenant, source, &read);
    let whole = Arc::new(Whole { context: Context { text, citations }, digest });
    core.cache.keep(key, Arc::clone(&whole));
    Ok(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_holds_the_tenant_and_every_version() {
        let one = [("a".to_owned(), 1, "2026-01-01".to_owned())];
        let two = [("a".to_owned(), 2, "2026-01-01".to_owned())];
        assert_ne!(versions("x", "s", &one).0, versions("y", "s", &one).0);
        assert_ne!(versions("x", "s", &one).1, versions("x", "s", &two).1);
    }

    #[test]
    fn a_kept_text_is_held_to_the_limit_of_the_call() {
        let context = Context { text: "x".repeat(100), citations: Vec::new() };
        let whole = Arc::new(Whole { context, digest: String::new() });
        assert!(within(Arc::clone(&whole), 100).is_ok());
        assert!(within(whole, 99).is_err());
    }

    #[test]
    fn the_cache_stays_within_its_bytes() {
        let cache = Cache::default();
        for at in 0..8 {
            let context = Context { text: "x".repeat(1024 * 1024), citations: Vec::new() };
            cache.keep(at.to_string(), Arc::new(Whole { context, digest: String::new() }));
        }
        assert!(cache.get("0").is_none());
        assert!(cache.get("7").is_some());
    }
}
