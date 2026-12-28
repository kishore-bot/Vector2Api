//! The search by words, alone and joined with the search by meaning. One
//! statement each, so one trip to the database.
//!
//! **Words.** Each word of the question is a `websearch_to_tsquery` of its own,
//! and a chunk needs only one of them. A word weighs `ln(1 + N / df)`: N the
//! chunks that the filters leave, df those with the word. So "the" says little and
//! a product code much; `ts_rank` knows no rarity. At most [`MOST_PER_WORD`]
//! chunks are read for a word, which bounds the cost of a common one.
//!
//! **Joined.** By rank, not by score (reciprocal rank fusion, Cormack, Clarke and
//! Buettcher, SIGIR 2009): a cosine and a word weight have no common scale. The
//! chunks that hold a code or number of the question are a third list, so that an
//! exact name is not outvoted by chunks that are near and share filler words.
//!
//! **`holds`.** Whether the words alone are a good reason to show the chunk when
//! its cosine is under `min_score`: it holds a word of the question with a digit
//! or `_` (a code, a number), or words of at least half the weight of all of them.

use v2_db_use::{Fixed, Kind};

use super::sql::{BOTH, WORDS};

/// The `k` of reciprocal rank fusion, as in the paper.
const K: u32 = 60;
const MOST_PER_WORD: u32 = 1001;

/// document, position, content, distance, version, source, dated, found by, holds.
const COLUMNS: &[Kind] = &[
    Kind::Text, Kind::Int, Kind::Text, Kind::Float, Kind::Int, Kind::Text, Kind::Date, Kind::Text, Kind::Bool,
];

/// Which documents count. The parameters are those of model, sources, since and until.
fn documents(model: u8, sources: u8, since: u8, until: u8) -> String {
    format!(
        "d.tenant = :tenant AND NOT d.removed AND d.model = ${model} AND d.source = ANY(${sources}::text[]) \
         AND (${since}::date IS NULL OR d.dated >= ${since}::date) \
         AND (${until}::date IS NULL OR d.dated <= ${until}::date)"
    )
}

fn chunks(documents: &str) -> String {
    format!(
        "c.tenant = :tenant AND EXISTS (SELECT 1 FROM v2_rag_documents AS d \
         WHERE d.tenant = c.tenant AND d.document = c.document AND {documents})"
    )
}

/// The `WITH` parts that end in `worded`: the chunks by their words, the best
/// `depth` of them, with their rank.
fn worded(language: &str, documents: &str, words: u8, depth: u8) -> String {
    let chunks = chunks(documents);
    format!(
        "terms AS (SELECT t.n, websearch_to_tsquery('{language}'::regconfig, t.word) AS q, \
         (t.word ~ '[0-9_]' AND length(t.word) >= 3) AS named \
         FROM unnest(${words}::text[]) WITH ORDINALITY AS t(word, n)), \
         hit AS (SELECT t.n, h.document, h.position FROM terms AS t CROSS JOIN LATERAL (\
         SELECT c.document, c.position FROM v2_rag_chunks AS c \
         WHERE {chunks} AND c.words_{language} @@ t.q LIMIT {MOST_PER_WORD}) AS h), \
         total AS (SELECT COALESCE(sum(d.chunks), 0)::float8 AS n FROM v2_rag_documents AS d WHERE {documents}), \
         weight AS (SELECT t.n, t.named, ln(1 + (SELECT n FROM total) / greatest(count(h.n), 1)) AS weight \
         FROM terms AS t LEFT JOIN hit AS h ON h.n = t.n WHERE numnode(t.q) > 0 GROUP BY t.n, t.named), \
         matched AS (SELECT h.document, h.position, sum(w.weight) AS weight, bool_or(w.named) AS named \
         FROM hit AS h JOIN weight AS w ON w.n = h.n GROUP BY h.document, h.position), \
         worded AS (SELECT m.document, m.position, \
         (m.named OR m.weight >= 0.5 * (SELECT sum(w.weight) FROM weight AS w)) AS holds, \
         row_number() OVER (ORDER BY m.weight DESC, m.document, m.position) AS rank, \
         CASE WHEN m.named THEN row_number() OVER (PARTITION BY m.named \
         ORDER BY m.weight DESC, m.document, m.position) END AS name_rank \
         FROM matched AS m ORDER BY m.named DESC, m.weight DESC, m.document, m.position LIMIT ${depth})"
    )
}

/// The content and the document of the chunks of `found`, in its order.
fn shown(distance: &str) -> String {
    format!(
        "SELECT f.document, f.position, c.content, {distance} AS distance, s.version, s.source, s.dated, \
         f.found_by, f.holds FROM found AS f \
         JOIN v2_rag_chunks AS c ON c.tenant = :tenant AND c.document = f.document AND c.position = f.position \
         JOIN v2_rag_documents AS s ON s.tenant = :tenant AND s.document = f.document \
         ORDER BY f.score DESC, f.word_rank, f.document, f.position"
    )
}

/// `$1` vector, `$2` model, `$3` sources, `$4` since, `$5` until, `$6` top_k,
/// `$7` how many each list gives, `$8` the words.
pub(crate) fn both_sql(language: &str) -> String {
    let documents = documents(2, 3, 4, 5);
    let (chunks, worded) = (chunks(&documents), worded(language, &documents, 8, 7));
    let shown = shown("c.embedding <=> $1::halfvec");
    format!(
        "WITH {worded}, \
         near AS (SELECT n.document, n.position, \
         row_number() OVER (ORDER BY n.distance, n.document, n.position) AS rank FROM (\
         SELECT c.document, c.position, c.embedding <=> $1::halfvec AS distance FROM v2_rag_chunks AS c \
         WHERE {chunks} ORDER BY c.embedding <=> $1::halfvec LIMIT $7) AS n), \
         found AS (SELECT COALESCE(n.document, w.document) AS document, \
         COALESCE(n.position, w.position) AS position, \
         COALESCE(1.0::float8 / ({K} + n.rank), 0) + COALESCE(1.0::float8 / ({K} + w.rank), 0) \
         + COALESCE(1.0::float8 / ({K} + w.name_rank), 0) AS score, \
         w.rank AS word_rank, \
         CASE WHEN n.rank IS NULL THEN 'words' WHEN w.rank IS NULL THEN 'meaning' ELSE 'both' END AS found_by, \
         COALESCE(w.holds, FALSE) AS holds \
         FROM near AS n FULL OUTER JOIN worded AS w ON w.document = n.document AND w.position = n.position \
         ORDER BY score DESC, word_rank, document, position LIMIT $6) \
         {shown}"
    )
}

/// `$1` model, `$2` sources, `$3` since, `$4` until, `$5` top_k, `$6` the words.
pub(crate) fn words_sql(language: &str) -> String {
    let worded = worded(language, &documents(1, 2, 3, 4), 6, 5);
    let shown = shown("NULL::float8");
    format!(
        "WITH {worded}, \
         found AS (SELECT w.document, w.position, \
         COALESCE(1.0::float8 / ({K} + w.rank), 0) + COALESCE(1.0::float8 / ({K} + w.name_rank), 0) AS score, w.rank AS word_rank, \
         'words' AS found_by, w.holds FROM worded AS w) \
         {shown}"
    )
}

pub(crate) fn statements(language: &str) -> [Fixed; 2] {
    let keep = super::ddl::keep;
    [
        Fixed::new(BOTH, keep(both_sql(language)), COLUMNS),
        Fixed::new(WORDS, keep(words_sql(language)), COLUMNS),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_texts_are_accepted_and_every_table_is_bound_to_the_tenant() {
        for sql in [both_sql("english"), words_sql("english")] {
            let read = v2_db::fixed_text::read(&sql, true);
            assert!(read.is_ok(), "{sql}: {read:?}");
            // Chunks, documents, the count of them and the join at the end.
            let chunks = sql.matches("FROM v2_rag_chunks AS c").count() + sql.matches("JOIN v2_rag_chunks AS c").count();
            assert_eq!(sql.matches("c.tenant = :tenant").count(), chunks, "{sql}");
            assert!(sql.contains("d.tenant = :tenant") && sql.contains("s.tenant = :tenant"), "{sql}");
            assert!(sql.contains("words_english @@") && sql.contains("'english'::regconfig"), "{sql}");
        }
    }
}
