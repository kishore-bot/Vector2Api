-- Chat history schema v1. Review and apply as the deployment database owner.
-- Each row belongs to one user in one tenant. Row-level security is forced, as for memory.
-- Messages are deleted with their thread. Retention is `History.purge_expired` (per user) or a
-- maintenance job with the same rule.
BEGIN;

CREATE SCHEMA IF NOT EXISTS vector2_history;

CREATE TABLE vector2_history.threads (
    tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 256),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 256),
    thread text NOT NULL CHECK (octet_length(thread) BETWEEN 1 AND 128),
    summary text NOT NULL DEFAULT '' CHECK (octet_length(summary) <= 16384),
    covers bigint NOT NULL DEFAULT 0 CHECK (covers >= 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant, owner, thread)
);
CREATE INDEX threads_retention ON vector2_history.threads (tenant, owner, updated_at);

-- The identity gives each message an order. Appends hold the thread row lock, so ids
-- are visible in order and a summary that covers id N never misses an older message.
CREATE TABLE vector2_history.messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    tenant text NOT NULL,
    owner text NOT NULL,
    thread text NOT NULL,
    role text NOT NULL CHECK (role IN ('user', 'assistant')),
    content text NOT NULL CHECK (octet_length(content) BETWEEN 1 AND 262144),
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (tenant, owner, thread)
        REFERENCES vector2_history.threads (tenant, owner, thread) ON DELETE CASCADE
);
CREATE INDEX messages_thread ON vector2_history.messages (tenant, owner, thread, id);

ALTER TABLE vector2_history.threads ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_history.threads FORCE ROW LEVEL SECURITY;
CREATE POLICY threads_tenant_owner ON vector2_history.threads
    USING (
        tenant = NULLIF(pg_catalog.current_setting('vector2_history.tenant', true), '')
        AND owner = NULLIF(pg_catalog.current_setting('vector2_history.owner', true), '')
    )
    WITH CHECK (
        tenant = NULLIF(pg_catalog.current_setting('vector2_history.tenant', true), '')
        AND owner = NULLIF(pg_catalog.current_setting('vector2_history.owner', true), '')
    );

ALTER TABLE vector2_history.messages ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_history.messages FORCE ROW LEVEL SECURITY;
CREATE POLICY messages_tenant_owner ON vector2_history.messages
    USING (
        tenant = NULLIF(pg_catalog.current_setting('vector2_history.tenant', true), '')
        AND owner = NULLIF(pg_catalog.current_setting('vector2_history.owner', true), '')
    )
    WITH CHECK (
        tenant = NULLIF(pg_catalog.current_setting('vector2_history.tenant', true), '')
        AND owner = NULLIF(pg_catalog.current_setting('vector2_history.owner', true), '')
    );

COMMIT;
