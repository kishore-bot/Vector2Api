//! The SQL of the audit log that the triggers, the check and `verify` share, so
//! a hash is computed by the same text where it is made and where it is checked.

use ring::digest::{SHA256, digest};

/// The functions and tables; the three `{..}` are the hashes below.
const INSTALL: &str = include_str!("install.sql");

/// A text with its length in front, so two fields never read as one.
fn part(value: &str) -> String {
    format!("(CASE WHEN ({value}) IS NULL THEN '-' ELSE octet_length({value}) || ':' || ({value}) END)")
}

fn hashed(salt: &str, text: &str) -> String {
    format!("sha256(coalesce({salt}, ''::bytea) || convert_to({text}, 'UTF8'))")
}

/// The commitment to who did it. An erase removes the name and the salt, and the
/// commitment stays in the chain.
fn who(salt: &str, actor: &str) -> String {
    hashed(salt, &part(actor))
}

/// The commitment to what was changed (and, for an erase, which entries it blanked).
fn what(salt: &str, changes: &str, covers: &str) -> String {
    hashed(salt, &format!("{} || {}", part(changes), part(&format!("array_to_string({covers}, ',')"))))
}

/// The hash of an entry `row` over the hash before it.
fn link(row: &str) -> String {
    let micros = format!("((extract(epoch FROM {row}.at) * 1000000)::bigint)::text");
    let parts = [
        part(&format!("{row}.tenant")),
        part(&format!("({row}.seq)::text")),
        part(&micros),
        part(&format!("{row}.model")),
        part(&format!("{row}.action")),
        part(&format!("{row}.key")),
        format!("encode({row}.who_hash, 'hex')"),
        format!("encode({row}.what_hash, 'hex')"),
    ];
    hashed(&format!("{row}.prev"), &parts.join(" || "))
}

fn functions() -> String {
    INSTALL
        .replace("{WHO:who|p_actor}", &who("who", "p_actor"))
        .replace("{WHAT:what|p_changes|p_covers}", &what("what", "p_changes", "p_covers"))
        .replace("{CHAIN:e}", &link("e"))
}

pub(super) fn short(text: &str) -> String {
    digest(&SHA256, text.as_bytes()).as_ref()[..6].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A quoted name; the names are those of the models, checked at startup.
fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// One audited table, as the arguments of its triggers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub table: String,
    /// model, key, tenant, deleted, encrypted columns, hidden columns, person columns.
    pub args: [String; 7],
}

/// The install of the triggers on exactly these tables, with the check that says
/// whether the database has them. With no table it takes the triggers away.
#[derive(Clone, Debug)]
pub struct Install {
    pub digest: String,
    pub sql: String,
    pub check: String,
    /// The statement that opens a write of an app with these tables.
    pub run: String,
    /// The same for the writes of an erase: no value goes into the log.
    pub erase: String,
}

/// Removes every trigger that writes entries, and the functions of older installs.
const DROP: &str = r"
    FOR one IN SELECT g.tgname AS name, g.tgrelid::regclass AS on_table FROM pg_trigger AS g
        WHERE g.tgname LIKE 'v2\_audit\_w%' AND NOT g.tgisinternal LOOP
        EXECUTE format('DROP TRIGGER %I ON %s', one.name, one.on_table);
    END LOOP;
    FOR one IN SELECT p.oid::regprocedure AS name FROM pg_proc AS p
        WHERE p.proname LIKE 'v2\_audit\_%run\_vector2\_migrate\_%' AND p.pronamespace = 'public'::regnamespace LOOP
        EXECUTE format('DROP FUNCTION %s', one.name);
    END LOOP;";

#[must_use]
pub fn install(tables: &[Table]) -> Install {
    let functions = if tables.is_empty() { String::new() } else { functions() };
    let digest = short(&format!("{functions}{tables:?}"));
    let run = format!("v2_audit_run_vector2_migrate_{digest}");
    let erase = format!("v2_audit_erase_run_vector2_migrate_{digest}");
    let mut body = format!("{functions}\n{DROP}\n");
    let mut wanted: Vec<(&str, String)> = Vec::new();
    for one in tables {
        let args = one.args.iter().map(|arg| literal(arg)).collect::<Vec<_>>().join(", ");
        let on = format!("public.{}", name(&one.table));
        for (letter, event, rows) in [
            ("a", "INSERT", "NEW TABLE AS new_rows"),
            ("b", "UPDATE", "OLD TABLE AS old_rows NEW TABLE AS new_rows"),
            ("c", "DELETE", "OLD TABLE AS old_rows"),
        ] {
            let trigger = format!("v2_audit_w{letter}_{digest}");
            body.push_str(&format!(
                "CREATE TRIGGER {trigger} AFTER {event} ON {on} REFERENCING {rows} FOR EACH STATEMENT \
                 EXECUTE FUNCTION public.v2_audit_write({args});\n"
            ));
            wanted.push((&one.table, trigger));
        }
    }
    if !tables.is_empty() {
        for (function, erasing) in [(&run, "''"), (&erase, "'on'")] {
            body.push_str(&format!(
                "CREATE FUNCTION public.{function}(p_user text) RETURNS integer LANGUAGE sql AS $f$\n\
                 SELECT set_config('vector2.user', coalesce(p_user, ''), true);\n\
                 SELECT set_config('vector2.erase', {erasing}, true);\n\
                 SELECT 1 $f$;\n"
            ));
        }
    }
    body.push_str(CLOSE);
    // The guards of the log itself must be there too; with nothing marked only
    // the absence of the writing triggers is asked.
    let mut like = r"v2\_audit\_w%";
    if !tables.is_empty() {
        like = r"v2\_audit\_%";
        for guard in ["v2_audit_at_commit", "v2_audit_keep", "v2_audit_no_truncate"] {
            wanted.push(("v2_audit", guard.to_owned()));
        }
    }
    wanted.sort();
    let have = wanted.iter().map(|(table, trigger)| format!("{table}.{trigger}.O")).collect::<Vec<_>>().join(",");
    let mut check = format!(
        "SELECT (SELECT coalesce(string_agg(c.relname::text || '.' || g.tgname::text || '.' || g.tgenabled::text, ',' \
         ORDER BY c.relname COLLATE \"C\", g.tgname COLLATE \"C\"), '') \
         FROM pg_trigger AS g JOIN pg_class AS c ON c.oid = g.tgrelid \
         WHERE g.tgname LIKE '{like}' AND NOT g.tgisinternal) = {}",
        literal(&have)
    );
    if !tables.is_empty() {
        check.push_str(&format!(" AND to_regprocedure('public.{run}(text)') IS NOT NULL"));
    }
    Install {
        sql: format!("DO $v2$\nDECLARE one record;\nBEGIN\n{body}\nEND $v2$"),
        check,
        run: format!("SELECT public.{run}($1::text)"),
        erase: format!("SELECT public.{erase}($1::text)"),
        digest,
    }
}

/// Nobody but the owner calls a function of the log.
const CLOSE: &str = r"
    FOR one IN SELECT p.oid::regprocedure AS name FROM pg_proc AS p
        WHERE p.proname LIKE 'v2\_audit\_%' AND p.pronamespace = 'public'::regnamespace LOOP
        EXECUTE format('REVOKE ALL ON FUNCTION %s FROM PUBLIC', one.name);
    END LOOP;";

/// What the user of the app may call when another user migrates: the two
/// statements that open a write, and the erase and the export of a person.
/// `role` is quoted already.
#[must_use]
pub fn grant(role: &str) -> String {
    let role = role.replace('\'', "''");
    format!(
        "DO $v2$\nDECLARE one record;\nBEGIN\n    FOR one IN SELECT p.oid::regprocedure AS name FROM pg_proc AS p \
         WHERE p.pronamespace = 'public'::regnamespace AND (p.proname IN ('v2_audit_forget', 'v2_audit_of_person') \
         OR p.proname LIKE 'v2\\_audit\\_%run\\_vector2\\_migrate\\_%') LOOP\n        \
         EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO %s', one.name, '{role}');\n    END LOOP;\nEND $v2$"
    )
}

/// The entries of the chain that do not hold: `[tenant, seq, what is wrong]`,
/// then one line `[tenant, seq, ""]` for the head of each chain, all from one look.
#[must_use]
pub fn verify() -> String {
    let link = link("e");
    let who = who("e.who_salt", "e.actor");
    let what = what("e.what_salt", "e.changes", "e.covers");
    format!(
        "WITH covered AS MATERIALIZED (SELECT DISTINCT tenant, unnest(covers) AS id FROM public.v2_audit \
             WHERE action = 'erase' AND ($1::text = '' OR tenant = $1::text)), \
         e AS (SELECT a.*, lag(a.hash) OVER w AS before, lag(a.seq) OVER w AS seq_before FROM public.v2_audit AS a \
             WHERE ($1::text = '' OR a.tenant = $1::text) WINDOW w AS (PARTITION BY a.tenant ORDER BY a.seq)), \
         bad AS (SELECT e.tenant, e.seq, CASE \
             WHEN e.seq IS NULL THEN 'an entry that is not in the chain' \
             WHEN e.seq <> coalesce(e.seq_before, 0) + 1 THEN 'an entry before this one is missing' \
             WHEN e.prev IS DISTINCT FROM coalesce(e.before, ''::bytea) THEN 'the entry before this one was changed' \
             WHEN e.hash IS DISTINCT FROM {link} THEN 'the entry was changed' \
             WHEN e.who_salt IS NOT NULL AND e.who_hash IS DISTINCT FROM {who} THEN 'the user of the entry was changed' \
             WHEN e.what_salt IS NOT NULL AND e.what_hash IS DISTINCT FROM {what} THEN 'the values of the entry were changed' \
             WHEN (e.who_salt IS NULL AND (e.actor IS NOT NULL OR NOT EXISTS (SELECT 1 FROM covered AS c \
                     WHERE c.tenant = e.tenant AND c.id = e.id))) \
                 OR (e.what_salt IS NULL AND (e.changes IS NOT NULL OR NOT EXISTS (SELECT 1 FROM covered AS c \
                     WHERE c.tenant = e.tenant AND c.id = e.id))) THEN 'the entry was blanked without an erase' \
             END AS wrong FROM e), \
         heads AS (SELECT h.tenant, h.seq, CASE WHEN l.hash IS DISTINCT FROM h.hash OR l.seq IS DISTINCT FROM h.seq \
             THEN 'the newest entries are missing' ELSE '' END AS wrong FROM public.v2_audit_heads AS h \
             LEFT JOIN LATERAL (SELECT seq, hash FROM public.v2_audit WHERE tenant = h.tenant AND seq IS NOT NULL \
                 ORDER BY seq DESC LIMIT 1) AS l ON true WHERE $1::text = '' OR h.tenant = $1::text) \
         (SELECT tenant, coalesce(seq, 0)::text, wrong FROM bad WHERE wrong IS NOT NULL ORDER BY tenant, seq LIMIT 100) \
         UNION ALL (SELECT tenant, seq::text, wrong FROM heads ORDER BY wrong = '', tenant LIMIT 10000) \
         UNION ALL (SELECT DISTINCT tenant, '0', 'the head of this chain is missing' FROM e \
             WHERE NOT EXISTS (SELECT 1 FROM public.v2_audit_heads AS h WHERE h.tenant = e.tenant) LIMIT 100)"
    )
}

/// Entries by `$1` tenant, `$2` model, `$3` key, `$4` from, `$5` to and `$6` how
/// many; an empty text asks for every one. Newest first.
pub const LIST: &str = "SELECT tenant, seq::text, to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), \
     model, action, coalesce(key, '-'), coalesce(actor, '-'), coalesce(changes, '') FROM public.v2_audit \
     WHERE ($1::text = '' OR tenant = $1::text) AND ($2::text = '' OR model = $2::text) \
       AND ($3::text = '' OR key = $3::text) AND ($4::text = '' OR at >= $4::text::timestamptz) \
       AND ($5::text = '' OR at < $5::text::timestamptz) \
     ORDER BY tenant, seq DESC LIMIT $6::text::bigint";

/// Whether the database has the log at all.
pub const PRESENT: &str = "SELECT to_regclass('public.v2_audit') IS NOT NULL";
