//! The fixed SQL. Every text names the tenant with `:tenant`.

use v2_db_use::{Fixed, Fun, Kind};

/// What is stored of a document, before anything is paid.
pub(crate) const STORED: Fun = Fun("stored");
pub(crate) const UPSERT: Fun = Fun("upsert");
/// The same content in a higher version: no new vectors.
pub(crate) const TOUCH: Fun = Fun("touch");
pub(crate) const REMOVE: Fun = Fun("remove");
pub(crate) const DROP_CHUNKS: Fun = Fun("drop_chunks");
pub(crate) const ADD_CHUNKS: Fun = Fun("add_chunks");
/// Lets the index look further when a filter leaves too few rows.
pub(crate) const TUNE: Fun = Fun("tune");
pub(crate) const NEAR: Fun = Fun("near");
pub(crate) const LIST: Fun = Fun("list");
pub(crate) const WHOLE: Fun = Fun("whole");
/// The type of the column of the vectors, which holds its size.
pub(crate) const COLUMN: Fun = Fun("column");
/// Chunks by meaning and by words, joined by rank (`find.rs`).
pub(crate) const BOTH: Fun = Fun("both");
pub(crate) const WORDS: Fun = Fun("words");
/// Whether the database knows the text search configuration.
pub(crate) const LANGUAGE: Fun = Fun("language");
/// Whether the column of the words of this language is there.
pub(crate) const WORDS_COLUMN: Fun = Fun("words_column");

const STORED_SQL: &str = "SELECT source, version, digest, removed FROM v2_rag_documents \
    WHERE tenant = :tenant AND document = $1";

// The row lock of the conflict settles two puts of one document at once. A removed
// document comes back only when the put saw that removal before it embedded: $9 is
// the version of the removed row it saw, or 0.
const UPSERT_SQL: &str = "INSERT INTO v2_rag_documents AS stored \
    (id, tenant, document, source, version, dated, digest, model, removed, chunks, bytes) \
    VALUES (gen_random_uuid(), :tenant, $1, $2, $3, COALESCE($4::date, CURRENT_DATE), $5, $6, FALSE, $7, $8) \
    ON CONFLICT (tenant, document) DO UPDATE SET version = EXCLUDED.version, dated = EXCLUDED.dated, \
    digest = EXCLUDED.digest, model = EXCLUDED.model, removed = FALSE, chunks = EXCLUDED.chunks, \
    bytes = EXCLUDED.bytes \
    WHERE stored.source = EXCLUDED.source AND stored.version < EXCLUDED.version \
    AND (NOT stored.removed OR stored.version = $9) RETURNING version";

const TOUCH_SQL: &str = "UPDATE v2_rag_documents SET version = $2, dated = COALESCE($3::date, dated) \
    WHERE tenant = :tenant AND document = $1 AND version < $2 AND digest = $4 AND NOT removed RETURNING version";

const REMOVE_SQL: &str = "UPDATE v2_rag_documents SET removed = TRUE, digest = '', chunks = 0, bytes = 0 \
    WHERE tenant = :tenant AND document = $1 AND NOT removed";

const DROP_CHUNKS_SQL: &str = "DELETE FROM v2_rag_chunks WHERE tenant = :tenant AND document = $1";

const ADD_CHUNKS_SQL: &str = "INSERT INTO v2_rag_chunks (id, tenant, document, position, content, embedding) \
    SELECT gen_random_uuid(), :tenant::text, $1::text, p.n - 1, p.content, p.embedding::halfvec \
    FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS p(content, embedding, n)";

// `set_config(..., true)` holds until the transaction ends.
const TUNE_SQL: &str = "SELECT set_config('hnsw.iterative_scan', 'strict_order', true), \
    set_config('hnsw.ef_search', '100', true) WHERE :tenant::text IS NOT NULL";

// The inner order is the distance alone, so that the index is used.
const NEAR_SQL: &str = "WITH near AS (\
    SELECT c.document, c.position, c.content, c.embedding <=> $1::halfvec AS distance \
    FROM v2_rag_chunks AS c WHERE c.tenant = :tenant AND EXISTS (\
    SELECT 1 FROM v2_rag_documents AS d WHERE d.tenant = c.tenant AND d.document = c.document \
    AND NOT d.removed AND d.model = $2 AND d.source = ANY($3::text[]) \
    AND ($4::date IS NULL OR d.dated >= $4::date) AND ($5::date IS NULL OR d.dated <= $5::date)) \
    ORDER BY c.embedding <=> $1::halfvec LIMIT $6) \
    SELECT n.document, n.position, n.content, n.distance, s.version, s.source, s.dated \
    FROM near AS n JOIN v2_rag_documents AS s ON s.tenant = :tenant AND s.document = n.document \
    ORDER BY n.distance, n.document, n.position";

const LIST_SQL: &str = "SELECT document, version, dated, chunks, bytes FROM v2_rag_documents \
    WHERE tenant = :tenant AND source = $1 AND NOT removed ORDER BY document LIMIT $2";

// The size is checked in the same snapshot as the read, so it stays bounded.
const WHOLE_SQL: &str = "SELECT d.document, d.version, d.dated, c.position, c.content \
    FROM v2_rag_documents AS d JOIN v2_rag_chunks AS c ON c.tenant = d.tenant AND c.document = d.document \
    WHERE d.tenant = :tenant AND d.source = $1 AND NOT d.removed AND (\
    SELECT COALESCE(sum(s.bytes + s.chunks * 64), 0) FROM v2_rag_documents AS s \
    WHERE s.tenant = :tenant AND s.source = $1 AND NOT s.removed) <= $2 \
    ORDER BY d.document, c.position";

const COLUMN_SQL: &str = "SELECT format_type(atttypid, atttypmod) FROM pg_attribute \
    WHERE attrelid = 'v2_rag_chunks'::regclass AND attname = 'embedding' AND :tenant::text IS NOT NULL";

const BASE: [Fixed; 11] = [
    Fixed::new(STORED, STORED_SQL, &[Kind::Text, Kind::Int, Kind::Text, Kind::Bool]),
    Fixed::new(UPSERT, UPSERT_SQL, &[Kind::Int]),
    Fixed::new(TOUCH, TOUCH_SQL, &[Kind::Int]),
    Fixed::new(REMOVE, REMOVE_SQL, &[]),
    Fixed::new(DROP_CHUNKS, DROP_CHUNKS_SQL, &[]),
    Fixed::new(ADD_CHUNKS, ADD_CHUNKS_SQL, &[]),
    Fixed::new(TUNE, TUNE_SQL, &[Kind::Text, Kind::Text]),
    Fixed::new(NEAR, NEAR_SQL, &[Kind::Text, Kind::Int, Kind::Text, Kind::Float, Kind::Int, Kind::Text, Kind::Date]),
    Fixed::new(LIST, LIST_SQL, &[Kind::Text, Kind::Int, Kind::Date, Kind::Int, Kind::Int]),
    Fixed::new(WHOLE, WHOLE_SQL, &[Kind::Text, Kind::Int, Kind::Date, Kind::Int, Kind::Text]),
    Fixed::new(COLUMN, COLUMN_SQL, &[Kind::Text]),
];

const LANGUAGE_SQL: &str = "SELECT cfgname::text FROM pg_ts_config WHERE cfgname = $1::text \
    AND pg_ts_config_is_visible(oid) AND :tenant::text IS NOT NULL";

const WORDS_COLUMN_SQL: &str = "SELECT attname::text FROM pg_attribute WHERE attrelid = 'v2_rag_chunks'::regclass \
    AND attname = $1::text AND NOT attisdropped AND :tenant::text IS NOT NULL";

/// Every statement of the module; `language` names the column of the words.
pub(crate) fn statements(language: &str) -> Vec<Fixed> {
    let mut all = BASE.to_vec();
    all.extend([
        Fixed::new(LANGUAGE, LANGUAGE_SQL, &[Kind::Text]),
        Fixed::new(WORDS_COLUMN, WORDS_COLUMN_SQL, &[Kind::Text]),
    ]);
    all.extend(crate::store::find::statements(language));
    all
}

#[cfg(test)]
pub(crate) const TEXTS: [&str; 11] = [
    STORED_SQL,
    UPSERT_SQL,
    TOUCH_SQL,
    REMOVE_SQL,
    DROP_CHUNKS_SQL,
    ADD_CHUNKS_SQL,
    TUNE_SQL,
    NEAR_SQL,
    LIST_SQL,
    WHOLE_SQL,
    COLUMN_SQL,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_is_accepted_and_names_the_tenant() {
        for sql in TEXTS.into_iter().chain([LANGUAGE_SQL, WORDS_COLUMN_SQL]) {
            let read = v2_db::fixed_text::read(sql, true);
            assert!(read.is_ok(), "{sql}: {read:?}");
        }
    }

    #[test]
    fn every_reading_and_changing_of_a_tenant_table_is_bound_to_the_tenant() {
        for sql in [STORED_SQL, TOUCH_SQL, REMOVE_SQL, DROP_CHUNKS_SQL, LIST_SQL] {
            assert!(sql.contains("WHERE tenant = :tenant"), "{sql}");
        }
        // Another tenant's document is never found: chunks and documents both.
        assert!(NEAR_SQL.contains("c.tenant = :tenant") && NEAR_SQL.contains("s.tenant = :tenant"));
        assert!(WHOLE_SQL.contains("d.tenant = :tenant") && WHOLE_SQL.contains("c.tenant = d.tenant"));
        assert!(UPSERT_SQL.contains(":tenant, $1") && ADD_CHUNKS_SQL.contains(":tenant::text"));
    }

    #[test]
    fn an_old_version_never_wins() {
        assert!(UPSERT_SQL.contains("stored.version < EXCLUDED.version"));
        assert!(TOUCH_SQL.contains("version < $2"));
    }
}
