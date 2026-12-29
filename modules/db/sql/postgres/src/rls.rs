//! The tenant policy applied by the PostgreSQL migration command.

use v2_db::fixed::DdlStep;
use v2_db::model::{Catalog, Kind};
use v2_migrate::Error;
use v2_sql::{Dialect, Postgres};

use crate::conn::Conn;
use crate::connector::Connector;
use crate::settings::Settings;

/// The owner of the steps, as the module of a schema step.
const OWNER_OF_STEPS: &str = "row_security";
pub(crate) const BIND: &str = "SELECT pg_catalog.set_config('vector2.tenant', $1, true)";
const PLACE: &str = "NULLIF(pg_catalog.current_setting('vector2.tenant', true), '')";
const ALLOW: &str = "vector2_tenant_allow";
const GUARD: &str = "vector2_tenant_guard";

fn literal(text: &str) -> String {
    format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

fn condition(name: &str, kind: Kind) -> Result<String, Error> {
    let field = Postgres.quote(name);
    match kind {
        Kind::Text => Ok(format!("{field} COLLATE \"C\" = {PLACE} COLLATE \"C\"")),
        Kind::Uuid => Ok(format!("{field} = {PLACE}::uuid")),
        Kind::Int => Ok(format!("{field} = {PLACE}::bigint")),
        _ => Err(Error::Plan("row security needs a tenant column of type text, uuid or bigint".into())),
    }
}

/// The deparser adds parentheses, schema spelling and text casts on literals.
/// Match the remaining generated expression and the policy's command and roles.
fn canonical(sql: &str) -> String {
    format!("pg_catalog.translate(pg_catalog.replace({sql}, 'pg_catalog.', ''), E' ()\t\n\r\"', '')")
}

fn policy_check(table: &str, condition: &str) -> String {
    let rendered = condition.replace("'vector2.tenant'", "'vector2.tenant'::text").replace("''", "''::text");
    let normal = canonical(&literal(&rendered));
    let using = "pg_catalog.pg_get_expr(p.polqual, p.polrelid)";
    let check = "pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid)";
    let expected = |sql| {
        let setting = literal("'vector2.tenant'::text");
        let empty = literal("''::text");
        format!(
            "pg_catalog.strpos({sql}, {setting}) > 0 AND \
             pg_catalog.strpos({sql}, {empty}) > 0 AND {} = {normal}",
            canonical(sql),
        )
    };
    let using = expected(using);
    let check = expected(check);
    format!(
        "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_class c \
                 WHERE c.oid = pg_catalog.to_regclass({name}) AND c.relkind = 'r' \
                 AND c.relrowsecurity AND c.relforcerowsecurity \
                 AND EXISTS (SELECT 1 FROM pg_catalog.pg_policy p WHERE p.polrelid = c.oid \
                 AND p.polname = '{ALLOW}' AND p.polpermissive AND p.polcmd = '*' \
                 AND p.polroles = ARRAY[0]::oid[] AND pg_catalog.pg_get_expr(p.polqual, p.polrelid) = 'true' \
                 AND pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) = 'true') \
                 AND EXISTS (SELECT 1 FROM pg_catalog.pg_policy p WHERE p.polrelid = c.oid \
                 AND p.polname = '{GUARD}' AND NOT p.polpermissive AND p.polcmd = '*' \
                 AND p.polroles = ARRAY[0]::oid[] AND {using} AND {check}))",
        name = literal(table),
    )
}

pub(crate) fn steps(catalog: &Catalog) -> Result<Vec<DdlStep>, Error> {
    // The engine removes old keys of `once` for every tenant, so that table has no policy.
    catalog.models.iter().filter(|model| &*model.table != v2_db::sweep_once::ONCE_TABLE)
        .filter_map(|model| model.tenant.map(|tenant| (model, model.field(tenant))))
        .map(|(model, field)| {
            let table = format!("public.{}", Postgres.quote(&model.table));
            let tenant = condition(&field.name, field.kind)?;
            // One statement: a migration sends its text as a prepared one.
            let sql = format!(
                "DO $vector2_rls$ BEGIN \
                 ALTER TABLE {table} ENABLE ROW LEVEL SECURITY; \
                 ALTER TABLE {table} FORCE ROW LEVEL SECURITY; \
                 DROP POLICY IF EXISTS {ALLOW} ON {table}; \
                 DROP POLICY IF EXISTS {GUARD} ON {table}; \
                 CREATE POLICY {ALLOW} ON {table} AS PERMISSIVE FOR ALL TO PUBLIC USING (true) WITH CHECK (true); \
                 CREATE POLICY {GUARD} ON {table} AS RESTRICTIVE FOR ALL TO PUBLIC \
                 USING ({tenant}) WITH CHECK ({tenant}); \
                 END $vector2_rls$"
            );
            let mut step = DdlStep::new(OWNER_OF_STEPS, &model.table, &sql);
            step.check = Some(policy_check(&table, &tenant));
            Ok(step)
        })
        .collect()
}

const ROLE: &str = "SELECT NOT EXISTS (SELECT 1 FROM pg_catalog.pg_roles r \
    WHERE (r.rolsuper OR r.rolbypassrls) AND pg_catalog.pg_has_role(current_user, r.oid, 'MEMBER'))";
const OWNER: &str = "SELECT COALESCE((SELECT pg_catalog.pg_has_role(current_user, c.relowner, 'MEMBER') \
    FROM pg_catalog.pg_class c WHERE c.oid = pg_catalog.to_regclass($1)), false)";

async fn yes(
    conn: &Conn, sql: &str, params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> Result<bool, Error> {
    let error = |_| Error::Usage("cannot check PostgreSQL row security with the runtime role".into());
    let row = conn.client().query_one(sql, params).await.map_err(error)?;
    row.try_get(0).map_err(error)
}

pub(crate) async fn verify_role(conn: &Conn, catalog: &Catalog) -> Result<(), Error> {
    if !yes(conn, ROLE, &[]).await? {
        return Err(Error::Usage("row security needs a runtime role without SUPERUSER or BYPASSRLS and without membership in such roles".into()));
    }
    for model in &catalog.models {
        let table = format!("public.{}", Postgres.quote(&model.table));
        if yes(conn, OWNER, &[&table]).await? {
            return Err(Error::Usage(format!("row security needs a runtime role that cannot own {}. Use a separate migration owner", model.table)));
        }
    }
    Ok(())
}

pub(crate) async fn verify_policies(conn: &Conn, steps: &[DdlStep]) -> Result<(), Error> {
    for step in steps.iter().filter(|step| step.owner == OWNER_OF_STEPS) {
        let check = step.check.as_deref().ok_or_else(|| Error::Plan("row policy has no check".into()))?;
        if !yes(conn, check, &[]).await? {
            return Err(Error::Plan(format!("row security policy missing or changed for {}. Run vector2 migrate", step.name)));
        }
    }
    Ok(())
}

pub(crate) async fn verify_start(settings: &Settings, catalog: &Catalog, steps: &[DdlStep]) -> Result<(), Error> {
    let connection = Connector::new(settings, false).map_err(Error::Usage)?
        .connect().await.map_err(Error::Database)?;
    let checked = async {
        verify_role(&connection, catalog).await?;
        verify_policies(&connection, steps).await
    }.await;
    connection.stop().await;
    checked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_comparisons_are_typed_and_empty_tenants_are_null() {
        assert_eq!(condition("tenant", Kind::Text).expect("tenant"), format!("\"tenant\" COLLATE \"C\" = {PLACE} COLLATE \"C\""));
        assert!(condition("tenant", Kind::Uuid).expect("tenant").ends_with("::uuid"));
        assert!(condition("tenant", Kind::Int).expect("tenant").ends_with("::bigint"));
        assert!(condition("tenant", Kind::Bool).is_err());
        assert!(PLACE.starts_with("NULLIF("));
    }
}

#[cfg(test)]
mod live;
