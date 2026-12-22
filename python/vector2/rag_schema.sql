-- RAG schema v1. Review and apply as the deployment database owner.
-- Application code uses this schema with ordinary parameter binding.
BEGIN;

CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;
CREATE SCHEMA IF NOT EXISTS vector2_rag;

CREATE TABLE vector2_rag.documents (
    tenant text NOT NULL,
    document text NOT NULL,
    dimensions integer NOT NULL CHECK (dimensions BETWEEN 1 AND 2000),
    PRIMARY KEY (tenant, document)
);

CREATE TABLE vector2_rag.chunks (
    tenant text NOT NULL,
    document text NOT NULL,
    position bigint NOT NULL CHECK (position BETWEEN 1 AND 128),
    content text NOT NULL CHECK (octet_length(content) BETWEEN 1 AND 16384),
    embedding public.vector NOT NULL CHECK (public.vector_dims(embedding) BETWEEN 1 AND 2000),
    PRIMARY KEY (tenant, document, position),
    FOREIGN KEY (tenant, document) REFERENCES vector2_rag.documents (tenant, document) ON DELETE CASCADE
);

ALTER TABLE vector2_rag.documents ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_rag.documents FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_documents ON vector2_rag.documents
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_rag.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_rag.tenant', true), ''));

ALTER TABLE vector2_rag.chunks ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_rag.chunks FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_chunks ON vector2_rag.chunks
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_rag.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_rag.tenant', true), ''));

COMMIT;
