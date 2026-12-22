-- AI ledger schema v1. Review and apply as the deployment database owner.
-- Grant the trusted application role USAGE on this schema and SELECT, INSERT
-- and UPDATE on its tables. Keep schema creation and DELETE privileges with
-- the deployer. As with the ORM, the database login belongs to trusted code.
BEGIN;

CREATE SCHEMA vector2_ai;

CREATE TABLE vector2_ai.calls (
    tenant text NOT NULL,
    subject text NOT NULL,
    digest text NOT NULL,
    fence text NOT NULL,
    request_id text NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    admitted_at timestamptz NOT NULL,
    lease_until timestamptz NOT NULL,
    accounted_at timestamptz,
    status text NOT NULL CHECK (status IN ('active', 'succeeded', 'failed', 'cancelled', 'uncertain')),
    input_tokens bigint NOT NULL CHECK (input_tokens >= 0),
    output_tokens bigint NOT NULL CHECK (output_tokens >= 0),
    cached_tokens bigint NOT NULL CHECK (cached_tokens >= 0),
    reasoning_tokens bigint NOT NULL CHECK (reasoning_tokens >= 0),
    cost bigint NOT NULL CHECK (cost >= 0),
    PRIMARY KEY (tenant, subject, digest),
    CHECK ((status = 'active') = (accounted_at IS NULL))
);

CREATE INDEX calls_rate ON vector2_ai.calls (tenant, admitted_at DESC) INCLUDE (subject);
CREATE INDEX calls_active ON vector2_ai.calls (tenant, lease_until) WHERE status = 'active';
CREATE INDEX calls_retention ON vector2_ai.calls (accounted_at) WHERE accounted_at IS NOT NULL;

CREATE TABLE vector2_ai.spend (
    tenant text NOT NULL,
    subject text NOT NULL, -- Empty is the tenant total.
    day date NOT NULL,
    cost numeric NOT NULL CHECK (cost >= 0),
    PRIMARY KEY (tenant, subject, day)
);
CREATE INDEX spend_retention ON vector2_ai.spend (day);

ALTER TABLE vector2_ai.calls ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_ai.calls FORCE ROW LEVEL SECURITY;
CREATE POLICY calls_tenant ON vector2_ai.calls
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''));

ALTER TABLE vector2_ai.spend ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_ai.spend FORCE ROW LEVEL SECURITY;
CREATE POLICY spend_tenant ON vector2_ai.spend
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''));

-- Both entry points hold the same tenant lock before reading or changing
-- accounting. The separate commands in these VOLATILE functions take fresh
-- READ COMMITTED snapshots after acquiring the lock.
CREATE FUNCTION vector2_ai.expire(p_tenant text, p_now timestamptz)
RETURNS void LANGUAGE sql SET search_path TO pg_catalog AS $$
    WITH expired AS (
        UPDATE vector2_ai.calls SET status = 'uncertain', accounted_at = lease_until
        WHERE tenant = p_tenant AND status = 'active' AND lease_until <= p_now
        RETURNING subject, (lease_until AT TIME ZONE 'UTC')::date AS day, cost
    )
    INSERT INTO vector2_ai.spend AS totals (tenant, subject, day, cost)
    SELECT p_tenant, keys.subject, expired.day, sum(expired.cost)
    FROM expired CROSS JOIN LATERAL (VALUES (expired.subject), ('')) AS keys(subject)
    GROUP BY keys.subject, expired.day
    ON CONFLICT (tenant, subject, day) DO UPDATE SET cost = totals.cost + EXCLUDED.cost;
$$;

CREATE FUNCTION vector2_ai.reserve(
    p_tenant text, p_subject text, p_digest text, p_fence text, p_provider text,
    p_model text, p_request text, estimate bigint[], tenant_quota bigint[],
    user_quota bigint[], lease_seconds bigint
) RETURNS text LANGUAGE plpgsql VOLATILE
SET search_path TO pg_catalog SET vector2_ai.tenant TO '' AS $$
DECLARE
    checked_at timestamptz;
    today date;
    month_start date;
    principal text;
    caps bigint[];
    recent bigint;
    recent_tokens numeric;
    parallel_calls bigint;
    older_active_tokens numeric;
    active_cost numeric;
    daily_cost numeric;
    monthly_cost numeric;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'Set the AI ledger database isolation to READ COMMITTED';
    END IF;
    PERFORM set_config('vector2_ai.tenant', p_tenant, true);
    PERFORM pg_advisory_xact_lock(hashtextextended(p_tenant, 4901));
    checked_at := clock_timestamp();
    today := (checked_at AT TIME ZONE 'UTC')::date;
    month_start := date_trunc('month', today::timestamp)::date;
    PERFORM vector2_ai.expire(p_tenant, checked_at);

    IF EXISTS (
        SELECT FROM vector2_ai.calls WHERE tenant = p_tenant AND subject = p_subject AND digest = p_digest
    ) THEN
        RETURN 'duplicate';
    END IF;
    FOR principal, caps IN SELECT * FROM (VALUES ('', tenant_quota), (p_subject, user_quota)) AS limits LOOP
        IF estimate[1] + estimate[2] > caps[2] THEN
            RETURN 'quota';
        END IF;
        SELECT count(*), coalesce(sum(input_tokens + output_tokens), 0) INTO recent, recent_tokens
        FROM vector2_ai.calls
        WHERE tenant = p_tenant AND admitted_at > checked_at - interval '60 seconds'
          AND (principal = '' OR subject = principal);
        SELECT count(*), coalesce(sum(cost), 0),
               coalesce(sum(input_tokens + output_tokens) FILTER (
                   WHERE admitted_at <= checked_at - interval '60 seconds'
               ), 0)
        INTO parallel_calls, active_cost, older_active_tokens
        FROM vector2_ai.calls WHERE tenant = p_tenant AND status = 'active'
          AND (principal = '' OR subject = principal);
        IF recent >= caps[1] OR parallel_calls >= caps[3]
            OR recent_tokens + older_active_tokens + estimate[1] + estimate[2] > caps[2] THEN
            RETURN 'quota';
        END IF;
        SELECT coalesce(sum(cost) FILTER (WHERE day = today), 0), coalesce(sum(cost), 0)
        INTO daily_cost, monthly_cost
        FROM vector2_ai.spend WHERE tenant = p_tenant AND subject = principal AND day BETWEEN month_start AND today;
        IF daily_cost + active_cost + estimate[5] > caps[4]
            OR monthly_cost + active_cost + estimate[5] > caps[5]
            OR monthly_cost + active_cost >= caps[6]
            OR monthly_cost + active_cost + estimate[5] > caps[6]
        THEN
            RETURN 'spend';
        END IF;
    END LOOP;
    INSERT INTO vector2_ai.calls (
        tenant, subject, digest, fence, request_id, provider, model, admitted_at, lease_until, status,
        input_tokens, output_tokens, cached_tokens, reasoning_tokens, cost
    ) VALUES (
        p_tenant, p_subject, p_digest, p_fence, p_request, p_provider, p_model, checked_at,
        checked_at + interval '1 second' * lease_seconds, 'active',
        estimate[1], estimate[2], estimate[3], estimate[4], estimate[5]
    );
    RETURN 'admitted';
END;
$$;

CREATE FUNCTION vector2_ai.settle(
    p_tenant text, p_subject text, p_digest text, p_fence text, p_status text, actual bigint[]
) RETURNS boolean LANGUAGE plpgsql VOLATILE
SET search_path TO pg_catalog SET vector2_ai.tenant TO '' AS $$
DECLARE
    checked_at timestamptz;
    booked_at timestamptz;
    booked_cost bigint;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'Set the AI ledger database isolation to READ COMMITTED';
    END IF;
    PERFORM set_config('vector2_ai.tenant', p_tenant, true);
    PERFORM pg_advisory_xact_lock(hashtextextended(p_tenant, 4901));
    checked_at := clock_timestamp();
    UPDATE vector2_ai.calls SET
        status = CASE WHEN actual IS NULL AND lease_until <= checked_at THEN 'uncertain' ELSE p_status END,
        accounted_at = least(lease_until, checked_at),
        input_tokens = coalesce(actual[1], input_tokens),
        output_tokens = coalesce(actual[2], output_tokens),
        cached_tokens = coalesce(actual[3], cached_tokens),
        reasoning_tokens = coalesce(actual[4], reasoning_tokens),
        cost = coalesce(actual[5], cost)
    WHERE tenant = p_tenant AND subject = p_subject AND digest = p_digest AND fence = p_fence AND status = 'active'
    RETURNING accounted_at, cost INTO booked_at, booked_cost;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    IF booked_cost > 0 THEN
        INSERT INTO vector2_ai.spend AS totals (tenant, subject, day, cost)
        SELECT p_tenant, keys.subject, (booked_at AT TIME ZONE 'UTC')::date, booked_cost
        FROM (VALUES (p_subject), ('')) AS keys(subject)
        ON CONFLICT (tenant, subject, day) DO UPDATE SET cost = totals.cost + EXCLUDED.cost;
    END IF;
    RETURN true;
END;
$$;

REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA vector2_ai FROM PUBLIC;
-- Grant EXECUTE on these functions to the trusted application role.
-- Use a maintenance role with access through the row policies to prune in
-- batches of at most 1,000. Keep finalized calls for the deployment's full
-- idempotency and audit window. Call keys can be reused after their row is
-- pruned. Keep spend rows for at least the entire current UTC month.
--
-- DELETE FROM vector2_ai.calls WHERE ctid IN (
--   SELECT ctid FROM vector2_ai.calls WHERE accounted_at < $1::timestamptz
--   ORDER BY accounted_at LIMIT 1000
-- );
-- DELETE FROM vector2_ai.spend WHERE ctid IN (
--   SELECT ctid FROM vector2_ai.spend WHERE day < $1::date
--   ORDER BY day LIMIT 1000
-- );
COMMIT;
