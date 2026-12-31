//! `rag.put/1` and `rag.remove/1`: a document is replaced in one transaction, only
//! by a higher version. The same content is never embedded again.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};
use v2_db_use::Param;
use v2_sdk::Error;

use crate::chunk;
use crate::core::{Asker, Core};
use crate::embed;
use crate::errors::{invalid, superseded};
use crate::limits::{self, MAX_CHUNKS, MAX_ID_BYTES, TEXT_BYTES};
use crate::plan::{Plan, Stored, decide};
use crate::queue;
use crate::store::functions::UNQUEUE;
use crate::store::sql;

/// One document as the app gives it.
pub(crate) struct Doc {
    pub(crate) document: String,
    pub(crate) text: String,
    pub(crate) source: String,
    pub(crate) version: i64,
    /// None: today, or the stored date when only the version changes.
    pub(crate) dated: Option<String>,
}

/// What a put did.
pub(crate) enum Done {
    Stored(usize),
    Unchanged(usize),
    /// The job that will store it.
    Queued(String),
}

impl Doc {
    pub(crate) fn check(&self, sources: &[String]) -> Result<(), Error> {
        limits::text(&self.document, MAX_ID_BYTES, "document id")?;
        if !sources.contains(&self.source) {
            return Err(invalid("Use a RAG source ID configured for this application."));
        }
        limits::version(self.version)?;
        if let Some(dated) = &self.dated {
            limits::date(dated)?;
        }
        limits::text(&self.text, TEXT_BYTES, "document text").map(drop)
    }
}

/// What the stored vectors are made from: another model, size, source or cut is
/// other content.
pub(crate) fn digest(model: &str, dimensions: usize, source: &str, chunks: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in [model, &dimensions.to_string(), source].into_iter().chain(chunks.iter().copied()) {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    let mut out = String::with_capacity(64);
    for byte in hash.finalize() {
        // Writing to a text cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

async fn stored(core: &Core, tenant: &str, document: &str) -> Result<Option<Stored>, Error> {
    let found = core.fixed_run(sql::STORED, None, tenant, &[document.into()]).await?;
    let Some(row) = found.rows().first() else { return Ok(None) };
    Ok(Some(Stored { source: row.get(0)?, version: row.get(1)?, digest: row.get(2)?, removed: row.get(3)? }))
}

/// A write that changed nothing lost a race: fine when the same content won.
async fn lost(core: &Core, tenant: &str, doc: &Doc, digest: &str, chunks: usize) -> Result<Done, Error> {
    let now = stored(core, tenant, &doc.document).await?;
    match decide(now.as_ref(), &doc.source, doc.version, digest)? {
        Plan::Nothing => Ok(Done::Unchanged(chunks)),
        _ => Err(superseded("The document changed at the same moment. Put it again.")),
    }
}

async fn touch(core: &Core, tenant: &str, doc: &Doc, digest: &str, chunks: usize) -> Result<Done, Error> {
    let args: [Param; 4] =
        [doc.document.as_str().into(), doc.version.into(), doc.dated.clone().into(), digest.into()];
    let touched = core.fixed_run(sql::TOUCH, None, tenant, &args).await?;
    if touched.rows().is_empty() {
        return lost(core, tenant, doc, digest, chunks).await;
    }
    Ok(Done::Unchanged(chunks))
}

/// Replaces the chunks. The vectors are made already. `from_queue` writes only
/// while the queued text is still there, and `seen_removed` is the version of the
/// removed row that the put saw, or 0: a removal during the embedding wins.
#[allow(clippy::too_many_arguments)]
async fn write(
    from_queue: bool,
    core: &Core,
    tenant: &str,
    doc: &Doc,
    digest: &str,
    chunks: &[&str],
    vectors: Vec<String>,
    seen_removed: i64,
) -> Result<Done, Error> {
    let bytes: usize = chunks.iter().map(|chunk| chunk.len()).sum();
    let head: [Param; 9] = [
        doc.document.as_str().into(),
        doc.source.as_str().into(),
        doc.version.into(),
        doc.dated.clone().into(),
        digest.into(),
        core.settings.model.as_str().into(),
        (chunks.len() as i64).into(),
        (bytes as i64).into(),
        seen_removed.into(),
    ];
    let contents: Vec<String> = chunks.iter().map(|chunk| (*chunk).to_owned()).collect();
    let rows: [Param; 3] = [doc.document.as_str().into(), contents.into(), vectors.into()];
    let written = core
        .store
        .transaction(async |transaction| {
            let id = Some(transaction.id());
            // The queued texts first, then the document: the order of `remove`,
            // so the two never wait for each other in a circle.
            let waiting = [doc.document.as_str().into(), doc.version.into()];
            let waiting = transaction.run(UNQUEUE, Some(tenant), &waiting).await?.count()?;
            if from_queue && waiting == 0 {
                // The error rolls the whole write back.
                return Err(superseded("The queued document was removed or passed by a newer one."));
            }
            if core.fixed_run(sql::UPSERT, id, tenant, &head).await?.rows().is_empty() {
                return Ok(false);
            }
            core.fixed_run(sql::DROP_CHUNKS, id, tenant, &[doc.document.as_str().into()]).await?;
            core.fixed_run(sql::ADD_CHUNKS, id, tenant, &rows).await?;
            Ok(true)
        })
        .await?;
    if written { Ok(Done::Stored(chunks.len())) } else { lost(core, tenant, doc, digest, chunks.len()).await }
}

/// `may_queue` is false inside the job that stores a queued document.
pub(crate) async fn put(core: &Core, asker: &Asker, doc: &Doc, may_queue: bool) -> Result<Done, Error> {
    let settings = &core.settings;
    doc.check(&settings.sources)?;
    let chunks = chunk::split(&doc.text, settings.chunk_bytes, settings.overlap_bytes);
    if !(1..=MAX_CHUNKS).contains(&chunks.len()) {
        return Err(invalid(
            "Supply from 1 to 128 text chunks. Split the document, or raise [rag] chunk_bytes.",
        ));
    }
    let digest = digest(&settings.model, settings.dimensions, &doc.source, &chunks);
    let before = stored(core, &asker.tenant, &doc.document).await?;
    match decide(before.as_ref(), &doc.source, doc.version, &digest)? {
        Plan::Nothing => Ok(Done::Unchanged(chunks.len())),
        Plan::Touch => touch(core, &asker.tenant, doc, &digest, chunks.len()).await,
        Plan::Write => match core.jobs {
            Some(jobs) if may_queue && doc.text.len() > settings.job_bytes => {
                queue::add(core, jobs, asker, doc).await.map(Done::Queued)
            }
            _ => {
                let seen_removed = before.as_ref().filter(|row| row.removed).map_or(0, |row| row.version);
                let vectors = embed::vectors(core, asker, &chunks, !may_queue).await?;
                write(!may_queue, core, &asker.tenant, doc, &digest, &chunks, vectors, seen_removed).await
            }
        },
    }
}

/// Also drops queued puts, so none brings the document back.
pub(crate) async fn remove(core: &Core, tenant: &str, document: &str) -> Result<bool, Error> {
    limits::text(document, MAX_ID_BYTES, "document id")?;
    core.store
        .transaction(async |transaction| {
            let id = Some(transaction.id());
            // The queued texts first: a job that is writing holds its row from
            // its start, so this waits for it and the removal sees what it wrote.
            let queued = transaction.run(UNQUEUE, Some(tenant), &[document.into(), i64::MAX.into()]).await?.count()?;
            let gone = core.fixed_run(sql::REMOVE, id, tenant, &[document.into()]).await?.changed() > 0;
            core.fixed_run(sql::DROP_CHUNKS, id, tenant, &[document.into()]).await?;
            Ok(gone || queued > 0)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Doc {
        Doc { document: "d".into(), text: "t".into(), source: "manuals".into(), version: 1, dated: None }
    }

    #[test]
    fn a_wrong_document_is_refused() {
        let sources = vec!["manuals".to_owned()];
        assert!(doc().check(&sources).is_ok());
        for wrong in [
            Doc { document: String::new(), ..doc() },
            Doc { document: "x".repeat(129), ..doc() },
            Doc { source: "other".into(), ..doc() },
            Doc { version: 0, ..doc() },
            Doc { dated: Some("tomorrow".into()), ..doc() },
            Doc { text: String::new(), ..doc() },
            Doc { text: "a\0".into(), ..doc() },
            Doc { text: "x".repeat(TEXT_BYTES + 1), ..doc() },
        ] {
            assert!(wrong.check(&sources).is_err());
        }
    }

    #[test]
    fn the_digest_sees_every_part() {
        let one = digest("m", 768, "s", &["ab", "c"]);
        assert_eq!(one.len(), 64);
        for other in [
            digest("n", 768, "s", &["ab", "c"]),
            digest("m", 512, "s", &["ab", "c"]),
            digest("m", 768, "t", &["ab", "c"]),
            digest("m", 768, "s", &["a", "bc"]),
        ] {
            assert_ne!(one, other);
        }
    }
}
