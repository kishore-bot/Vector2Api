CREATE TABLE IF NOT EXISTS public.v2_audit (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    xid bigint NOT NULL,
    tenant text NOT NULL,
    seq bigint,
    at timestamptz NOT NULL,
    model text NOT NULL,
    action text NOT NULL,
    key text,
    actor text,
    changes text,
    subjects text[],
    covers bigint[],
    who_salt bytea,
    who_hash bytea NOT NULL,
    what_salt bytea,
    what_hash bytea NOT NULL,
    prev bytea,
    hash bytea,
    UNIQUE (tenant, seq)
);
CREATE INDEX IF NOT EXISTS v2_audit_of_row ON public.v2_audit (tenant, model, key);
CREATE INDEX IF NOT EXISTS v2_audit_open ON public.v2_audit (xid) WHERE seq IS NULL;
CREATE TABLE IF NOT EXISTS public.v2_audit_heads (tenant text PRIMARY KEY, seq bigint NOT NULL, hash bytea NOT NULL);

CREATE OR REPLACE FUNCTION public.v2_audit_add(p_tenant text, p_model text, p_action text, p_key text,
    p_actor text, p_changes text, p_subjects text[], p_covers bigint[])
RETURNS void LANGUAGE plpgsql SET search_path = public, pg_temp AS $f$
DECLARE
    who bytea := uuid_send(gen_random_uuid());
    what bytea := uuid_send(gen_random_uuid());
BEGIN
    INSERT INTO public.v2_audit (xid, tenant, at, model, action, key, actor, changes, subjects, covers,
        who_salt, who_hash, what_salt, what_hash)
    VALUES (txid_current(), p_tenant, statement_timestamp(), p_model, p_action, p_key, p_actor, p_changes,
        p_subjects, p_covers, who, {WHO:who|p_actor}, what, {WHAT:what|p_changes|p_covers});
END $f$;

-- One changed row. `args` are those of the trigger: model, key, tenant, deleted, encrypted, hidden, person.
CREATE OR REPLACE FUNCTION public.v2_audit_row(args text[], old_row jsonb, new_row jsonb)
RETURNS void LANGUAGE plpgsql SET search_path = public, pg_temp AS $f$
DECLARE
    sealed text[] := string_to_array(args[4], ',');
    people text[] := string_to_array(args[6], ',');
    one jsonb := coalesce(new_row, old_row);
    o jsonb := old_row - string_to_array(args[5], ',');
    n jsonb := new_row - string_to_array(args[5], ',');
    owner_of text := coalesce(one ->> args[2], '');
    row_key text := one ->> args[1];
    actor text := nullif(current_setting('vector2.user', true), '');
    done text := 'change';
    names text[];
    body jsonb := '{}';
    gone bigint[];
    subjects text[];
    f text;
BEGIN
    IF old_row IS NULL THEN
        done := 'add';
    ELSIF new_row IS NULL THEN
        done := 'remove';
    ELSE
        SELECT coalesce(array_agg(k ORDER BY k), '{}') INTO names
            FROM jsonb_object_keys(n) AS k WHERE n -> k IS DISTINCT FROM o -> k;
        IF cardinality(names) = 0 THEN
            RETURN;
        END IF;
        IF args[3] <> '' AND o ->> args[3] IS NULL AND n ->> args[3] IS NOT NULL THEN
            done := 'remove';
        END IF;
        SELECT jsonb_object_agg(k, o -> k), jsonb_object_agg(k, n -> k) INTO o, n FROM unnest(names) AS k;
    END IF;
    IF coalesce(current_setting('vector2.erase', true), '') = 'on' THEN
        -- A person is erased: no value goes into the log, and what the log holds of the row goes.
        WITH blank AS (
            UPDATE public.v2_audit SET changes = NULL, what_salt = NULL, subjects = NULL
            WHERE tenant = owner_of AND model = args[0] AND key = row_key AND what_salt IS NOT NULL
                AND action <> 'erase'
            RETURNING id)
        SELECT array_agg(id ORDER BY id) INTO gone FROM blank;
        SELECT jsonb_build_object('fields', coalesce(jsonb_agg(k ORDER BY k), '[]')) INTO body
            FROM jsonb_object_keys(coalesce(n, o)) AS k;
        PERFORM public.v2_audit_add(owner_of, args[0], 'erase', row_key, NULL, body::text, NULL, gone);
        RETURN;
    END IF;
    SELECT array_agg(DISTINCT v) INTO subjects
        FROM unnest(people) AS p, LATERAL (VALUES (old_row ->> p), (new_row ->> p)) AS both_rows(v) WHERE v IS NOT NULL;
    FOREACH f IN ARRAY coalesce(sealed, '{}') LOOP
        IF o ->> f IS NOT NULL THEN o := jsonb_set(o, ARRAY[f], '"[encrypted]"'); END IF;
        IF n ->> f IS NOT NULL THEN n := jsonb_set(n, ARRAY[f], '"[encrypted]"'); END IF;
    END LOOP;
    IF o IS NOT NULL THEN body := body || jsonb_build_object('before', o); END IF;
    IF n IS NOT NULL THEN body := body || jsonb_build_object('after', n); END IF;
    PERFORM public.v2_audit_add(owner_of, args[0], done, row_key, actor, body::text, subjects, NULL);
END $f$;

CREATE OR REPLACE FUNCTION public.v2_audit_write()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $f$
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM public.v2_audit_row(TG_ARGV, NULL, to_jsonb(r)) FROM new_rows AS r;
    ELSIF TG_OP = 'DELETE' THEN
        PERFORM public.v2_audit_row(TG_ARGV, to_jsonb(r), NULL) FROM old_rows AS r;
    ELSE
        PERFORM public.v2_audit_row(TG_ARGV, a.j, b.j)
            FROM (SELECT to_jsonb(x) AS j FROM old_rows AS x) AS a
            JOIN (SELECT to_jsonb(y) AS j FROM new_rows AS y) AS b ON a.j ->> TG_ARGV[1] = b.j ->> TG_ARGV[1];
    END IF;
    RETURN NULL;
END $f$;

-- Runs at COMMIT: the lock of a tenant's chain is the last one that a transaction takes.
CREATE OR REPLACE FUNCTION public.v2_audit_chain()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $f$
DECLARE
    chain text;
    e public.v2_audit;
    n bigint;
    last bytea;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM public.v2_audit WHERE id = NEW.id AND seq IS NULL) THEN
        RETURN NULL;
    END IF;
    FOR chain IN SELECT DISTINCT tenant FROM public.v2_audit WHERE xid = txid_current() AND seq IS NULL ORDER BY 1 LOOP
        INSERT INTO public.v2_audit_heads AS h (tenant, seq, hash) VALUES (chain, 0, ''::bytea)
            ON CONFLICT (tenant) DO UPDATE SET seq = h.seq
            RETURNING seq, hash INTO n, last;
        FOR e IN SELECT * FROM public.v2_audit WHERE xid = txid_current() AND seq IS NULL AND tenant = chain ORDER BY id LOOP
            n := n + 1;
            e.seq := n;
            e.prev := last;
            last := {CHAIN:e};
            UPDATE public.v2_audit SET seq = n, prev = e.prev, hash = last WHERE id = e.id;
        END LOOP;
        UPDATE public.v2_audit_heads SET seq = n, hash = last WHERE tenant = chain;
    END LOOP;
    RETURN NULL;
END $f$;

-- Only the chaining of a new entry and the blanking of an erase may change one; nothing removes one.
CREATE OR REPLACE FUNCTION public.v2_audit_keep()
RETURNS trigger LANGUAGE plpgsql SET search_path = public, pg_temp AS $f$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF (NEW.id, NEW.tenant, NEW.at, NEW.model, NEW.action, NEW.key, NEW.covers, NEW.who_hash, NEW.what_hash)
            IS NOT DISTINCT FROM
            (OLD.id, OLD.tenant, OLD.at, OLD.model, OLD.action, OLD.key, OLD.covers, OLD.who_hash, OLD.what_hash) THEN
            IF OLD.seq IS NULL AND NEW.seq IS NOT NULL
                AND (NEW.actor, NEW.changes, NEW.who_salt, NEW.what_salt)
                    IS NOT DISTINCT FROM (OLD.actor, OLD.changes, OLD.who_salt, OLD.what_salt) THEN
                RETURN NEW;
            END IF;
            IF current_setting('vector2.erase', true) = 'on'
                AND (NEW.seq, NEW.prev, NEW.hash) IS NOT DISTINCT FROM (OLD.seq, OLD.prev, OLD.hash)
                AND (NEW.actor IS NULL OR NEW.actor = OLD.actor)
                AND (NEW.changes IS NULL OR NEW.changes = OLD.changes) THEN
                RETURN NEW;
            END IF;
        END IF;
    END IF;
    RAISE EXCEPTION 'the audit log cannot be changed or removed' USING ERRCODE = 'insufficient_privilege';
END $f$;

DROP TRIGGER IF EXISTS v2_audit_keep ON public.v2_audit;
CREATE TRIGGER v2_audit_keep BEFORE UPDATE OR DELETE ON public.v2_audit
    FOR EACH ROW EXECUTE FUNCTION public.v2_audit_keep();
DROP TRIGGER IF EXISTS v2_audit_no_truncate ON public.v2_audit;
CREATE TRIGGER v2_audit_no_truncate BEFORE TRUNCATE ON public.v2_audit
    FOR EACH STATEMENT EXECUTE FUNCTION public.v2_audit_keep();
DROP TRIGGER IF EXISTS v2_audit_at_commit ON public.v2_audit;
CREATE CONSTRAINT TRIGGER v2_audit_at_commit AFTER INSERT ON public.v2_audit
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.v2_audit_chain();

-- Erase of a person: their name as actor, and every entry of a row that was theirs.
CREATE OR REPLACE FUNCTION public.v2_audit_forget(p_tenant text, p_user text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $f$
DECLARE
    who bigint[];
    what bigint[];
    gone bigint[];
BEGIN
    PERFORM set_config('vector2.erase', 'on', true);
    WITH blank AS (
        UPDATE public.v2_audit SET actor = NULL, who_salt = NULL
        WHERE tenant = p_tenant AND actor = p_user AND who_salt IS NOT NULL
        RETURNING id)
    SELECT array_agg(id) INTO who FROM blank;
    WITH blank AS (
        UPDATE public.v2_audit SET changes = NULL, what_salt = NULL, subjects = NULL
        WHERE tenant = p_tenant AND what_salt IS NOT NULL AND action <> 'erase' AND (model, key) IN (
            SELECT model, key FROM public.v2_audit WHERE tenant = p_tenant AND p_user = ANY (subjects))
        RETURNING id)
    SELECT array_agg(id) INTO what FROM blank;
    PERFORM set_config('vector2.erase', '', true);
    SELECT array_agg(DISTINCT i ORDER BY i) INTO gone FROM unnest(coalesce(who, '{}') || coalesce(what, '{}')) AS i;
    IF gone IS NOT NULL THEN
        PERFORM public.v2_audit_add(p_tenant, 'userdata', 'erase', NULL, NULL, NULL, NULL, gone);
    END IF;
    RETURN coalesce(cardinality(gone), 0);
END $f$;

-- The entries of a person for an export, after the entry number `p_after`.
CREATE OR REPLACE FUNCTION public.v2_audit_of_person(p_tenant text, p_user text, p_after bigint)
RETURNS TABLE (id bigint, entry text) LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $f$
    SELECT a.id, jsonb_build_object('at', a.at, 'model', a.model, 'action', a.action, 'key', a.key,
            'actor', a.actor, 'changes', a.changes)::text
    FROM public.v2_audit AS a
    WHERE a.tenant = p_tenant AND (a.actor = p_user OR p_user = ANY (a.subjects)) AND a.id > p_after
    ORDER BY a.id LIMIT 200
$f$;
