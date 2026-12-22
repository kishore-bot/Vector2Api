-- Long-term agent memory schema v1. Review and apply as the deployment database owner.
-- Each row belongs to one user in one tenant. Row-level security is forced, as for RAG.
BEGIN;

CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;
CREATE SCHEMA IF NOT EXISTS vector2_memory;

CREATE TABLE vector2_memory.entries (
    tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 256),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 256),
    id text NOT NULL CHECK (id ~ '^[0-9a-f]{32}$'),
    content text NOT NULL CHECK (octet_length(content) BETWEEN 1 AND 2048),
    embedding public.vector NOT NULL CHECK (public.vector_dims(embedding) BETWEEN 1 AND 2000),
    created_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant, owner, id),
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '365 days')
);

CREATE INDEX entries_retention ON vector2_memory.entries (tenant, owner, expires_at);

ALTER TABLE vector2_memory.entries ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_memory.entries FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_owner_entries ON vector2_memory.entries
    USING (
        tenant = NULLIF(pg_catalog.current_setting('vector2_memory.tenant', true), '')
        AND owner = NULLIF(pg_catalog.current_setting('vector2_memory.owner', true), '')
    )
    WITH CHECK (
        tenant = NULLIF(pg_catalog.current_setting('vector2_memory.tenant', true), '')
        AND owner = NULLIF(pg_catalog.current_setting('vector2_memory.owner', true), '')
    );

COMMIT;
