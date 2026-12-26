//! `rag.search/1` and `rag.context/1`: the closest chunks of the tenant's documents.

use v2_db_use::Param;
use v2_sdk::{Error, Val};

use crate::core::{Asker, Core};
use crate::embed;
use crate::errors::invalid;
use crate::limits::{self, CHUNK_BYTES};
use crate::quote;
use crate::store::sql;

/// What to look for.
pub(crate) struct Query {
    pub(crate) question: String,
    pub(crate) top_k: i64,
    /// None: every configured source.
    pub(crate) sources: Option<Vec<String>>,
    pub(crate) since: Option<String>,
    pub(crate) until: Option<String>,
}

/// One chunk of one version of a document.
#[derive(Clone, Debug)]
pub(crate) struct Citation {
    pub(crate) document: String,
    pub(crate) index: i64,
    pub(crate) source: String,
    pub(crate) version: i64,
    pub(crate) dated: String,
}

impl Citation {
    /// `[document, index, source, version, dated]`.
    pub(crate) fn cell(&self) -> Val {
        Val::list([
            Val::from(self.document.as_str()),
            Val::Int(self.index),
            Val::from(self.source.as_str()),
            Val::Int(self.version),
            Val::from(self.dated.as_str()),
        ])
    }
}

pub(crate) struct Hit {
    pub(crate) citation: Citation,
    pub(crate) text: String,
    /// The cosine similarity: 1 is the same direction.
    pub(crate) score: f64,
}

/// Quoted data and the citations of it, in the order of relevance.
pub(crate) struct Context {
    pub(crate) text: String,
    pub(crate) citations: Vec<Citation>,
}

/// The sources that a search looks in: only configured ones.
pub(crate) fn sources(wanted: Option<&[String]>, configured: &[String]) -> Result<Vec<String>, Error> {
    let Some(wanted) = wanted else { return Ok(configured.to_vec()) };
    if wanted.is_empty() || wanted.iter().any(|one| !configured.contains(one)) {
        return Err(invalid("Use a RAG source ID configured for this application."));
    }
    Ok(wanted.to_vec())
}

pub(crate) async fn search(core: &Core, asker: &Asker, query: &Query) -> Result<Vec<Hit>, Error> {
    limits::text(&query.question, CHUNK_BYTES, "question")?;
    let top_k = limits::top_k(query.top_k)?;
    let sources = sources(query.sources.as_deref(), &core.settings.sources)?;
    for date in [&query.since, &query.until].into_iter().flatten() {
        limits::date(date)?;
    }
    let vector = embed::vectors(core, asker, &[&query.question], false).await?.pop().unwrap_or_default();
    let args: [Param; 6] = [
        vector.into(),
        core.settings.model.as_str().into(),
        sources.into(),
        query.since.clone().into(),
        query.until.clone().into(),
        top_k.into(),
    ];
    let tenant = asker.tenant.as_str();
    let found = core
        .store
        .transaction(async |transaction| {
            let id = Some(transaction.id());
            core.fixed_run(sql::TUNE, id, tenant, &[]).await?;
            core.fixed_run(sql::NEAR, id, tenant, &args).await
        })
        .await?;
    found
        .rows()
        .iter()
        .map(|row| {
            Ok(Hit {
                citation: Citation {
                    document: row.get(0)?,
                    index: row.get(1)?,
                    version: row.get(4)?,
                    source: row.get(5)?,
                    dated: row.get(6)?,
                },
                text: row.get(2)?,
                score: 1.0 - row.get::<f64>(3)?,
            })
        })
        .collect()
}

/// The hits of at least `min_score` as quoted data within `budget` bytes.
pub(crate) fn quoted(hits: &[Hit], min_score: f64, budget: usize) -> Context {
    let close: Vec<&Hit> = hits.iter().filter(|hit| hit.score >= min_score).collect();
    let (text, used) = quote::excerpts(close.iter().map(|hit| hit.text.as_str()), budget);
    Context { text, citations: used.into_iter().map(|at| close[at].citation.clone()).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(document: &str, text: &str, score: f64) -> Hit {
        let citation = Citation {
            document: document.into(),
            index: 0,
            source: "manuals".into(),
            version: 1,
            dated: "2026-01-01".into(),
        };
        Hit { citation, text: text.into(), score }
    }

    #[test]
    fn citations_follow_relevance_and_the_score() {
        let hits = [hit("a", "one", 0.9), hit("b", "two", 0.5), hit("c", "three", 0.1)];
        let context = quoted(&hits, 0.2, 4096);
        let named: Vec<&str> = context.citations.iter().map(|one| one.document.as_str()).collect();
        assert_eq!(named, ["a", "b"]);
        assert!(!context.text.contains("three"));
        assert!(quoted(&hits, 0.95, 4096).citations.is_empty());
    }

    #[test]
    fn only_configured_sources_are_searched() {
        let configured = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(sources(None, &configured).unwrap(), configured);
        assert!(sources(Some(&["c".to_owned()]), &configured).is_err());
        assert!(sources(Some(&[]), &configured).is_err());
    }
}
