-- RAG v1 to v2. Review and apply as the deployment database owner before upgrading the app.
-- Adding defaults gives existing rows version 1 and the reserved legacy source.
BEGIN;

ALTER TABLE vector2_rag.documents
    ADD COLUMN source text NOT NULL DEFAULT 'legacy' CHECK (source ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    ADD COLUMN version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    ADD COLUMN dated date,
    ADD CONSTRAINT document_rag_version UNIQUE (tenant, document, version);

ALTER TABLE vector2_rag.chunks
    ADD COLUMN version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    ADD CONSTRAINT chunk_rag_version FOREIGN KEY (tenant, document, version)
        REFERENCES vector2_rag.documents (tenant, document, version)
        DEFERRABLE INITIALLY DEFERRED;

COMMIT;
