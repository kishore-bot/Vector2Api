//! `rag.search/1` and `rag.context/1`: the closest chunks of the tenant's documents.

use v2_db_use::Param;
use v2_sdk::{Error, Val};

use crate::core::{Asker, Core};
use crate::embed;
use crate::errors::invalid;
use crate::limits::{self, CHUNK_BYTES};
use crate::quote;
use crate::store::sql;
use crate::words;

/// Which lists a search makes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum By {
    #[default]
    Both,
    Meaning,
    /// No embedding model is asked.
    Words,
}

impl By {
    pub(crate) fn of(name: &str) -> Result<Self, Error> {
        match name {
            "both" => Ok(Self::Both),
            "meaning" => Ok(Self::Meaning),
            "words" => Ok(Self::Words),
            _ => Err(invalid("Set by= to \"both\", \"meaning\" or \"words\".")),
        }
    }
}

/// What to look for.
pub(crate) struct Query {
    pub(crate) by: By,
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
    /// The cosine similarity: 1 is the same direction. None for a search by words.
    pub(crate) score: Option<f64>,
    /// "meaning", "words" or "both".
    pub(crate) found_by: String,
    /// The words alone are a good reason to show it (`store/find.rs`).
    pub(crate) holds: bool,
}

/// The most candidates of one list, and the least: joining needs more than `top_k`.
fn depth(top_k: i64) -> i64 {
    (top_k * 4).clamp(20, 100).max(top_k)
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
    let terms = match query.by {
        By::Meaning => Vec::new(),
        _ => words::terms(&query.question),
    };
    let tenant = asker.tenant.as_str();
    let model = || Param::from(core.settings.model.as_str());
    let (since, until): (Param, Param) = (query.since.clone().into(), query.until.clone().into());
    let found = if query.by == By::Words {
        let args = [model(), sources.into(), since, until, top_k.into(), terms.into()];
        core.fixed_run(sql::WORDS, None, tenant, &args).await?
    } else {
        let vector = embed::vectors(core, asker, &[&query.question], false).await?.pop().unwrap_or_default();
        let mut args: Vec<Param> = vec![vector.into(), model(), sources.into(), since, until, top_k.into()];
        let statement = if query.by == By::Both {
            args.extend([depth(top_k).into(), terms.into()]);
            sql::BOTH
        } else {
            sql::NEAR
        };
        core.store
            .transaction(async |transaction| {
                let id = Some(transaction.id());
                core.fixed_run(sql::TUNE, id, tenant, &[]).await?;
                core.fixed_run(statement, id, tenant, &args).await
            })
            .await?
    };
    found
        .rows()
        .iter()
        .map(|row| {
            let (found_by, holds) = match query.by {
                By::Meaning => ("meaning".to_owned(), false),
                _ => (row.get(7)?, row.get(8)?),
            };
            Ok(Hit {
                citation: Citation {
                    document: row.get(0)?,
                    index: row.get(1)?,
                    version: row.get(4)?,
                    source: row.get(5)?,
                    dated: row.get(6)?,
                },
                text: row.get(2)?,
                score: row.get::<Option<f64>>(3)?.map(|distance| 1.0 - distance),
                found_by,
                holds,
            })
        })
        .collect()
}

/// The hits of at least `min_score`, and those that their words hold, as quoted
/// data within `budget` bytes.
pub(crate) fn quoted(hits: &[Hit], min_score: f64, budget: usize) -> Context {
    let close: Vec<&Hit> = hits.iter().filter(|hit| hit.holds || hit.score.is_some_and(|score| score >= min_score)).collect();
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
        Hit { citation, text: text.into(), score: Some(score), found_by: "meaning".into(), holds: false }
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
    fn words_that_hold_pass_the_score() {
        let held = Hit { holds: true, score: Some(0.0), ..hit("code", "XR-200", 0.0) };
        assert_eq!(quoted(&[held], 0.9, 4096).citations.len(), 1);
    }

    #[test]
    fn each_list_gives_more_than_is_asked() {
        assert_eq!((depth(1), depth(5), depth(10), depth(100)), (20, 20, 40, 100));
    }

    #[test]
    fn only_configured_sources_are_searched() {
        let configured = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(sources(None, &configured).unwrap(), configured);
        assert!(sources(Some(&["c".to_owned()]), &configured).is_err());
        assert!(sources(Some(&[]), &configured).is_err());
    }
}
