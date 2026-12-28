//! The schema steps for pgvector. A step is a constant text, so there is one for
//! the column of each allowed size: `[rag] dimensions` picks it, and the
//! database itself refuses a vector of another size. The column is `halfvec`,
//! because pgvector indexes it up to 4000 dimensions and `vector` only up to
//! 2000 (pgvector README, "HNSW"). The search needs pgvector 0.8 (iterative
//! index scans).
//!
//! The words of a chunk are a generated `tsvector` column with a GIN index, one
//! for each `[rag] language` that was ever set. A step runs in a transaction, so
//! the index cannot be built `CONCURRENTLY` by it (docs/rag.md, "A large table").

use v2_db_use::Ddl;

/// A text for the whole life of the process. `open` runs once.
pub(crate) fn keep(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

const EXTENSION: Ddl = Ddl::new("vector", "CREATE EXTENSION IF NOT EXISTS vector");
const INDEX: Ddl = Ddl::new(
    "chunks_near",
    "CREATE INDEX IF NOT EXISTS v2_rag_chunks_near ON v2_rag_chunks USING hnsw (embedding halfvec_cosine_ops)",
);

macro_rules! column {
    ($size:literal) => {
        Ddl::new(
            concat!("chunks_", $size),
            concat!("ALTER TABLE v2_rag_chunks ADD COLUMN IF NOT EXISTS embedding halfvec(", $size, ")"),
        )
    };
}

const COLUMNS: [(usize, Ddl); 8] = [
    (256, column!(256)),
    (384, column!(384)),
    (512, column!(512)),
    (768, column!(768)),
    (1024, column!(1024)),
    (1536, column!(1536)),
    (2000, column!(2000)),
    (3072, column!(3072)),
];

/// The column of the words and its index. `language` is a plain identifier
/// (`settings.rs`).
fn words(language: &str) -> [Ddl; 2] {
    let column = format!(
        "ALTER TABLE v2_rag_chunks ADD COLUMN IF NOT EXISTS words_{language} tsvector \
         GENERATED ALWAYS AS (to_tsvector('{language}'::regconfig, content)) STORED"
    );
    let index = format!(
        "CREATE INDEX IF NOT EXISTS v2_rag_chunks_words_{language} ON v2_rag_chunks USING gin (words_{language})"
    );
    [
        Ddl::new(keep(format!("words_{language}")), keep(column)),
        Ddl::new(keep(format!("words_index_{language}")), keep(index)),
    ]
}

/// The steps for this size and language, in their order. `None` for a size
/// without a step.
pub(crate) fn steps(dimensions: usize, language: &str) -> Option<Vec<Ddl>> {
    let (_, column) = COLUMNS.iter().find(|(size, _)| *size == dimensions)?;
    let mut steps = vec![EXTENSION, *column, INDEX];
    steps.extend(words(language));
    Some(steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DIMENSIONS;

    #[test]
    fn every_allowed_size_has_a_step_that_names_it() {
        for size in DIMENSIONS {
            let steps = steps(usize::try_from(size).unwrap(), "simple").expect("a step");
            let shown = format!("{steps:?}");
            assert!(shown.contains(&format!("halfvec({size})")) && shown.contains(&format!("chunks_{size}")), "{shown}");
        }
        assert!(steps(100, "simple").is_none());
        let words = format!("{:?}", steps(256, "english").expect("steps"));
        assert!(words.contains("to_tsvector('english'::regconfig, content)") && words.contains("words_index_english"));
    }
}
