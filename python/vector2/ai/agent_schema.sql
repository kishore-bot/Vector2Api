-- Agent runs, approvals and the AI tool audit log. Apply as the deployment database owner.
-- The application role needs SELECT, INSERT, UPDATE and DELETE on vector2_agent.runs and
-- vector2_agent.approvals, and SELECT and INSERT on vector2_agent.audit. It gets no UPDATE or DELETE on
-- vector2_agent.audit: purge_audit (SECURITY DEFINER) is the only way to delete rows from it.
-- Every table is row-level-secured and forced, and the app sets the scope per transaction:
--   vector2_agent.tenant  the caller's tenant
--   vector2_agent.owner   the user who started the run (runs only)
-- Without a scope, a query returns no rows.

CREATE SCHEMA IF NOT EXISTS vector2_agent;

CREATE TABLE vector2_agent.runs (
    tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 255),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 255),
    id text NOT NULL CHECK (id ~ '^[0-9a-f]{32}$'),
    agent text NOT NULL CHECK (octet_length(agent) BETWEEN 1 AND 64),
    fingerprint text NOT NULL CHECK (fingerprint ~ '^[0-9a-f]{64}$'),
    state text NOT NULL CHECK (state IN ('waiting', 'running', 'done', 'unknown', 'refused')),
    task text NOT NULL CHECK (octet_length(task) BETWEEN 1 AND 4096),
    observations text NOT NULL DEFAULT '[]' CHECK (octet_length(observations) <= 196608),
    pending text CHECK (pending IS NULL OR octet_length(pending) <= 70000),
    in_flight text CHECK (in_flight IS NULL OR octet_length(in_flight) <= 1024),
    answer text CHECK (answer IS NULL OR octet_length(answer) <= 65536),
    segment integer NOT NULL DEFAULT 1 CHECK (segment BETWEEN 1 AND 1000),
    steps_left integer NOT NULL CHECK (steps_left BETWEEN 0 AND 64),
    tool_calls_left integer NOT NULL CHECK (tool_calls_left BETWEEN 0 AND 32),
    tokens_left bigint NOT NULL CHECK (tokens_left BETWEEN 0 AND 1048576),
    version bigint NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    lease_until timestamptz,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant, id)
);

CREATE TABLE vector2_agent.approvals (
    tenant text NOT NULL,
    run text NOT NULL,
    step integer NOT NULL CHECK (step BETWEEN 1 AND 1000),
    tool text NOT NULL CHECK (octet_length(tool) BETWEEN 1 AND 128),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    requested_by text NOT NULL,
    arguments text NOT NULL CHECK (octet_length(arguments) <= 65536),
    decision text NOT NULL DEFAULT 'pending' CHECK (decision IN ('pending', 'approved', 'rejected')),
    decided_by text,
    decided_at timestamptz,
    used boolean NOT NULL DEFAULT false,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant, run, step),
    FOREIGN KEY (tenant, run) REFERENCES vector2_agent.runs (tenant, id) ON DELETE CASCADE
);

CREATE TABLE vector2_agent.audit (
    tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 255),
    seq bigint GENERATED ALWAYS AS IDENTITY,
    at timestamptz NOT NULL DEFAULT now(),
    actor text NOT NULL,
    run text,
    step integer,
    agent text NOT NULL,
    tool text NOT NULL,
    digest text,
    fields text CHECK (fields IS NULL OR octet_length(fields) <= 1024),
    outcome text NOT NULL CHECK (outcome IN (
        'proposed', 'refused', 'approved', 'rejected', 'executed', 'failed', 'unknown')),
    duration_ms integer CHECK (duration_ms IS NULL OR duration_ms BETWEEN 0 AND 86400000),
    approver text,
    PRIMARY KEY (tenant, seq)
);

ALTER TABLE vector2_agent.runs ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_agent.runs FORCE ROW LEVEL SECURITY;
CREATE POLICY runs_owner ON vector2_agent.runs
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_agent.tenant', true), '')
           AND owner = NULLIF(pg_catalog.current_setting('vector2_agent.owner', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_agent.tenant', true), '')
           AND owner = NULLIF(pg_catalog.current_setting('vector2_agent.owner', true), ''));

ALTER TABLE vector2_agent.approvals ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_agent.approvals FORCE ROW LEVEL SECURITY;
CREATE POLICY approvals_tenant ON vector2_agent.approvals
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_agent.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_agent.tenant', true), ''));

ALTER TABLE vector2_agent.audit ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_agent.audit FORCE ROW LEVEL SECURITY;
CREATE POLICY audit_tenant ON vector2_agent.audit
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_agent.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_agent.tenant', true), ''));

-- The audit log is append-only. Only purge() may delete old rows, and it says so in its own scope.
CREATE FUNCTION vector2_agent.refuse_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF pg_catalog.current_setting('vector2_agent.purge', true) = 'on' AND TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'The AI audit log is append-only.' USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE TRIGGER audit_append_only BEFORE UPDATE OR DELETE ON vector2_agent.audit
    FOR EACH ROW EXECUTE FUNCTION vector2_agent.refuse_change();

-- One audit row, written in its own transaction (the caller runs it outside any transaction of its own).
CREATE FUNCTION vector2_agent.audit_write(
    p_tenant text, p_actor text, p_run text, p_step integer, p_agent text, p_tool text,
    p_digest text, p_fields text, p_outcome text, p_duration integer, p_approver text
) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    row_seq bigint;
BEGIN
    PERFORM pg_catalog.set_config('vector2_agent.tenant', p_tenant, true);
    INSERT INTO vector2_agent.audit (tenant, actor, run, step, agent, tool, digest, fields, outcome,
                                     duration_ms, approver)
    VALUES (p_tenant, p_actor, p_run, p_step, p_agent, p_tool, p_digest, p_fields, p_outcome,
            p_duration, p_approver)
    RETURNING seq INTO row_seq;
    RETURN row_seq;
END;
$$;

-- Bounded retention: deletes this tenant's audit rows older than `p_before`, at most `p_limit`.
-- SECURITY DEFINER, so the application role needs no DELETE on the audit table: this is the only way to delete.
CREATE FUNCTION vector2_agent.purge_audit(p_tenant text, p_before timestamptz, p_limit integer)
RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, vector2_agent AS $$
DECLARE
    removed integer;
BEGIN
    PERFORM pg_catalog.set_config('vector2_agent.tenant', p_tenant, true);
    PERFORM pg_catalog.set_config('vector2_agent.purge', 'on', true);
    WITH old AS (
        SELECT seq FROM vector2_agent.audit
        WHERE tenant = p_tenant AND at < p_before
        ORDER BY seq LIMIT p_limit
    )
    DELETE FROM vector2_agent.audit a USING old WHERE a.tenant = p_tenant AND a.seq = old.seq;
    GET DIAGNOSTICS removed = ROW_COUNT;
    PERFORM pg_catalog.set_config('vector2_agent.purge', 'off', true);
    RETURN removed;
END;
$$;
