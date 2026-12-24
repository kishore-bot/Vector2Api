-- AI ledger v1 to v2: feature names, cache-write tokens, refusal counts, spend warnings.
-- Review and apply as the deployment database owner before upgrading the app.
--
-- Rolling upgrade: v1 workers keep working during this step and after it. The 11-argument reserve
-- and the 5-entry settle keep their signatures and return types, so they are replaced with
-- CREATE OR REPLACE, which keeps their grants. They store feature '' and no written tokens.
--
-- Grants this step needs. The deployer runs them as the owner once the step has run. The test
-- suite runs the lines that start with "-- GRANT", with <app role> replaced by the role name.
-- GRANT SELECT, INSERT, UPDATE ON vector2_ai.refusals, vector2_ai.alerts TO <app role>;
-- GRANT EXECUTE ON FUNCTION vector2_ai.admit(text, text, text, text, text, text, text, text, bigint[], bigint[], bigint[], bigint) TO <app role>;
-- GRANT EXECUTE ON FUNCTION vector2_ai.reserve(text, text, text, text, text, text, text, bigint[], bigint[], bigint[], bigint, text) TO <app role>;
-- GRANT EXECUTE ON FUNCTION vector2_ai.warn(text, timestamptz, bigint, bigint, numeric, numeric, boolean) TO <app role>;
--
-- Existing rows get feature '' and written_tokens 0, which the report shows as "(none)" and zero.
BEGIN;

ALTER TABLE vector2_ai.calls
    ADD COLUMN feature text NOT NULL DEFAULT '' CHECK (octet_length(feature) <= 128),
    ADD COLUMN written_tokens bigint NOT NULL DEFAULT 0 CHECK (written_tokens >= 0);

CREATE TABLE vector2_ai.refusals (
    tenant text NOT NULL,
    subject text NOT NULL,
    day date NOT NULL,
    feature text NOT NULL CHECK (octet_length(feature) <= 128),
    provider text NOT NULL,
    model text NOT NULL,
    reason text NOT NULL CHECK (reason IN ('quota', 'spend')),
    refused bigint NOT NULL CHECK (refused >= 0),
    PRIMARY KEY (tenant, subject, day, feature, provider, model, reason)
);
CREATE INDEX refusals_retention ON vector2_ai.refusals (day);

CREATE TABLE vector2_ai.alerts (
    tenant text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('budget_daily', 'budget_monthly', 'spike')),
    window_key text NOT NULL,
    observed bigint NOT NULL CHECK (observed >= 0),
    threshold bigint NOT NULL CHECK (threshold >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant, kind, window_key)
);

ALTER TABLE vector2_ai.refusals ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_ai.refusals FORCE ROW LEVEL SECURITY;
CREATE POLICY refusals_tenant ON vector2_ai.refusals
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''));

ALTER TABLE vector2_ai.alerts ENABLE ROW LEVEL SECURITY;
ALTER TABLE vector2_ai.alerts FORCE ROW LEVEL SECURITY;
CREATE POLICY alerts_tenant ON vector2_ai.alerts
    USING (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''))
    WITH CHECK (tenant = NULLIF(pg_catalog.current_setting('vector2_ai.tenant', true), ''));

-- The admission body: the v1 reserve, with the feature name stored on the call.
CREATE FUNCTION vector2_ai.admit(
    p_tenant text, p_subject text, p_digest text, p_fence text, p_provider text,
    p_model text, p_request text, p_feature text, estimate bigint[], tenant_quota bigint[],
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
        input_tokens, output_tokens, cached_tokens, reasoning_tokens, cost, feature
    ) VALUES (
        p_tenant, p_subject, p_digest, p_fence, p_request, p_provider, p_model, checked_at,
        checked_at + interval '1 second' * lease_seconds, 'active',
        estimate[1], estimate[2], estimate[3], estimate[4], estimate[5], p_feature
    );
    RETURN 'admitted';
END;
$$;

-- Admission with a feature name. It records each refusal by quota or spend.
CREATE FUNCTION vector2_ai.reserve(
    p_tenant text, p_subject text, p_digest text, p_fence text, p_provider text,
    p_model text, p_request text, estimate bigint[], tenant_quota bigint[],
    user_quota bigint[], lease_seconds bigint, p_feature text
) RETURNS text LANGUAGE plpgsql VOLATILE
SET search_path TO pg_catalog AS $$
DECLARE
    decision text;
BEGIN
    decision := vector2_ai.admit(p_tenant, p_subject, p_digest, p_fence, p_provider, p_model, p_request,
                                 p_feature, estimate, tenant_quota, user_quota, lease_seconds);
    IF decision IN ('quota', 'spend') THEN
        -- admit() ends its own SET clause on return, so the row policy needs the tenant again.
        PERFORM set_config('vector2_ai.tenant', p_tenant, true);
        INSERT INTO vector2_ai.refusals AS r (tenant, subject, day, feature, provider, model, reason, refused)
        VALUES (p_tenant, p_subject, (clock_timestamp() AT TIME ZONE 'UTC')::date, p_feature,
                p_provider, p_model, decision, 1)
        ON CONFLICT (tenant, subject, day, feature, provider, model, reason)
        DO UPDATE SET refused = r.refused + 1;
    END IF;
    RETURN decision;
END;
$$;

-- The v1 signature, for workers that have not been restarted yet. It admits without a feature name.
CREATE OR REPLACE FUNCTION vector2_ai.reserve(
    p_tenant text, p_subject text, p_digest text, p_fence text, p_provider text,
    p_model text, p_request text, estimate bigint[], tenant_quota bigint[],
    user_quota bigint[], lease_seconds bigint
) RETURNS text LANGUAGE plpgsql VOLATILE
SET search_path TO pg_catalog AS $$
BEGIN
    RETURN vector2_ai.reserve(p_tenant, p_subject, p_digest, p_fence, p_provider, p_model, p_request,
                              estimate, tenant_quota, user_quota, lease_seconds, '');
END;
$$;

-- Same signature and return type as v1, so CREATE OR REPLACE keeps its grants. The actual array
-- has six entries in v2: input, output, cached, reasoning, cost and written. A five-entry array
-- from a v1 worker leaves written_tokens unchanged.
CREATE OR REPLACE FUNCTION vector2_ai.settle(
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
        cost = coalesce(actual[5], cost),
        written_tokens = coalesce(actual[6], written_tokens)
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

-- Spend warnings for the tenant total. Each warning is inserted once per window. No lock is taken:
-- concurrent inserts race on the primary key, so only the first one returns a row and only that
-- worker reports it. Budget warnings use settled spend and run on every call. The spike scan
-- (check_spike) compares the last 15 minutes with the average 15-minute slot of the 24 hours
-- before, and the caller runs it at most once a minute per tenant.
CREATE FUNCTION vector2_ai.warn(
    p_tenant text, p_now timestamptz, daily_limit bigint, monthly_limit bigint,
    budget_share numeric, spike_factor numeric, check_spike boolean
) RETURNS TABLE (alert_kind text, alert_window text, alert_observed bigint, alert_threshold bigint)
LANGUAGE plpgsql VOLATILE SET search_path TO pg_catalog SET vector2_ai.tenant TO '' AS $$
DECLARE
    today date;
    month_start date;
    day_spend numeric;
    month_spend numeric;
    last_slot numeric := 0;
    slot_average numeric := 0;
BEGIN
    PERFORM set_config('vector2_ai.tenant', p_tenant, true);
    today := (p_now AT TIME ZONE 'UTC')::date;
    month_start := date_trunc('month', today::timestamp)::date;
    SELECT coalesce(sum(cost) FILTER (WHERE day = today), 0), coalesce(sum(cost), 0)
    INTO day_spend, month_spend
    FROM vector2_ai.spend WHERE tenant = p_tenant AND subject = '' AND day BETWEEN month_start AND today;
    IF check_spike AND spike_factor > 0 THEN
        SELECT coalesce(sum(cost) FILTER (WHERE accounted_at > p_now - interval '15 minutes'), 0),
               coalesce(sum(cost) FILTER (WHERE accounted_at <= p_now - interval '15 minutes'), 0) / 95.0
        INTO last_slot, slot_average
        FROM vector2_ai.calls
        WHERE tenant = p_tenant AND accounted_at > p_now - interval '24 hours' AND accounted_at <= p_now;
    END IF;

    RETURN QUERY
    WITH candidates(kind, window_key, observed, threshold) AS (
        SELECT 'budget_daily', today::text, day_spend::bigint, daily_limit
        WHERE budget_share > 0 AND daily_limit > 0 AND day_spend >= budget_share * daily_limit
        UNION ALL
        SELECT 'budget_monthly', month_start::text, month_spend::bigint, monthly_limit
        WHERE budget_share > 0 AND monthly_limit > 0 AND month_spend >= budget_share * monthly_limit
        UNION ALL
        SELECT 'spike', (floor(extract(epoch FROM p_now) / 900))::bigint::text, last_slot::bigint,
               (spike_factor * slot_average)::bigint
        WHERE check_spike AND spike_factor > 0 AND last_slot > 0 AND slot_average > 0
          AND last_slot >= spike_factor * slot_average
    ), fired AS (
        INSERT INTO vector2_ai.alerts AS a (tenant, kind, window_key, observed, threshold)
        SELECT p_tenant, c.kind, c.window_key, c.observed, c.threshold FROM candidates AS c
        ON CONFLICT (tenant, kind, window_key) DO NOTHING
        RETURNING a.kind, a.window_key, a.observed, a.threshold
    )
    SELECT f.kind, f.window_key, f.observed, f.threshold FROM fired AS f;
END;
$$;

REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA vector2_ai FROM PUBLIC;
-- Retention for the new tables, as for calls and spend in ledger_schema.sql:
-- DELETE FROM vector2_ai.refusals WHERE day < $1::date;
-- DELETE FROM vector2_ai.alerts WHERE created_at < $1::timestamptz;
COMMIT;
