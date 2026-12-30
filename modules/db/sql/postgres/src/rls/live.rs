//! Live PostgreSQL checks, opt in with VECTOR_TEST_PG.

use super::*;
use crate::driver::PgDriver;
use crate::settings::Settings;
use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Rows};
use v2_db::model::{Field, FieldId, Model};
use v2_db::op::Op;

fn field(name: &str, kind: Kind) -> Field {
    Field {
        name: name.into(), kind, nullable: false, made: None, default: None,
        refers: None, encrypted: false, searchable: false, shape: None, max_bytes: 0,
    }
}

fn model(table: &str, tenant: Option<FieldId>) -> Model {
    Model {
        name: table.into(), table: table.into(), fields: vec![field("id", Kind::Int), field("tenant", Kind::Text)],
        key: FieldId(0), tenant, deleted: None, version: None, unique: vec![], index: vec![],
    }
}

#[tokio::test]
#[ignore = "needs VECTOR_TEST_PG for a disposable PostgreSQL administrator"]
async fn policies_restrict_updates_and_clear_the_binding_on_commit_and_rollback() {
    let config = std::env::var("VECTOR_TEST_PG").expect("disposable administrator settings");
    let mut pairs: Vec<_> = config.split_whitespace().filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
    pairs.retain(|(name, _)| !matches!(name.as_str(), "pool" | "row_security" | "replicas"));
    pairs.extend([("pool".into(), "1".into()), ("row_security".into(), "true".into())]);
    let settings = Settings::parse("", &pairs).expect("runtime settings");

    let pid = std::process::id();
    let name = format!("v2_rls_runtime_{pid}");
    let owner = format!("v2_rls_owner_{pid}");
    let protected = format!("v2_rls_protected_{pid}");
    let global = format!("v2_rls_global_{pid}");
    let catalog = Catalog { models: vec![model(&protected, Some(FieldId(1))), model(&global, None)] };
    let steps = steps(&catalog).expect("make policies");
    assert_eq!(steps.len(), 1);
    let connector = crate::connector::Connector::migration(&settings).expect("connector");
    let admin = connector.connect().await.expect("connect administrator");
    admin.batch(&format!(
        "CREATE ROLE {name}; CREATE ROLE {owner}; CREATE TABLE {protected} (id bigint PRIMARY KEY, tenant text NOT NULL);          CREATE TABLE {global} (id bigint PRIMARY KEY, tenant text NOT NULL);          INSERT INTO {protected} VALUES (1, 'a'), (2, 'b'); INSERT INTO {global} VALUES (1, 'a'), (2, 'b');          GRANT SELECT, UPDATE ON {protected}, {global} TO {name}; {};          CREATE POLICY extra_permissive ON {protected} FOR ALL USING (true) WITH CHECK (true);",
        steps[0].sql,
    )).await.expect("install tables and policies");
    verify_policies(&admin, &steps).await.expect("enabled, forced and restrictive policies");
    assert!(verify_role(&admin, &catalog).await.is_err());
    admin.batch(&format!("SET ROLE {name}")).await.expect("test runtime role");
    verify_role(&admin, &catalog).await.expect("non-owner runtime role");

    let pool = crate::pool::Pool::new(&settings).expect("limited test pool");
    let lease = async || {
        let mut lease = pool.lease().await.expect("test connection");
        lease.conn().batch(&format!("SET ROLE {name}")).await.expect("set test role");
        lease
    };
    let select = |table: &str| {
        let op = Op::Fixed {
            sql: format!("SELECT id FROM {table} ORDER BY id").into(), params: vec![], columns: 1, writes: false,
        };
        PgDriver::new(&settings).expect("test driver").prepare(&catalog, &op).expect("select plan")
    };
    let protected_query = select(&protected);
    let global_query = select(&global);
    let begin = Begin { writes: false, limit: settings.statement };
    // A call that needs a tenant and has none is an error, never "no rows".
    let mut transaction = crate::tx::PgTx::new(lease().await, begin, settings.statement);
    assert!(transaction.bind_tenant(&Datum::Null).await.is_err());
    transaction.rollback().await.expect("rollback without a tenant");
    for (tenant, expected, commit) in [(Some("a"), Some(1), true), (None, None, false), (Some("b"), Some(2), false), (None, None, true)] {
        let mut transaction = crate::tx::PgTx::new(lease().await, begin, settings.statement);
        // The empty text is what a session without a tenant holds: the policy hides all.
        let tenant = Datum::Text(tenant.unwrap_or("").into());
        transaction.bind_tenant(&tenant).await.expect("bind tenant");
        let rows = transaction.run(&protected_query, &[]).await.expect("tenant-scoped read");
        assert_eq!(rows.len(), usize::from(expected.is_some()));
        if let Some(expected) = expected {
            assert_eq!(rows.get(0, 0).expect("id"), Datum::Int(expected));
        }
        assert_eq!(transaction.run(&global_query, &[]).await.expect("global model").len(), 2);
        if commit {
            transaction.commit().await.expect("commit");
        } else {
            transaction.rollback().await.expect("rollback");
        }
        // Take the same pooled connection without RESET or SET ROLE to expose any leak.
        let mut next = pool.lease().await.expect("the pooled connection is reused");
        let row = next.conn().client().query_one("SELECT NULLIF(current_setting('vector2.tenant', true), '') IS NULL", &[])
            .await.expect("read reused session");
        assert!(row.get::<_, bool>(0));
        next.release().await;
    }

    let mut transaction = crate::tx::PgTx::new(lease().await, Begin { writes: true, ..begin }, settings.statement);
    transaction.bind_tenant(&Datum::Text("a".into())).await.expect("bind a");
    let op = Op::Fixed { sql: format!("UPDATE {protected} SET tenant = 'b' WHERE id = 1").into(), params: vec![], columns: 0, writes: true };
    let driver = PgDriver::new(&settings).expect("test driver");
    let prepared = driver.prepare(&catalog, &op).expect("update plan");
    assert!(transaction.run(&prepared, &[]).await.is_err());
    transaction.rollback().await.expect("rollback refused update");
    let mut transaction = crate::tx::PgTx::new(lease().await, begin, settings.statement);
    transaction.bind_tenant(&Datum::Text("a".into())).await.expect("bind a");
    assert!(transaction.bind_tenant(&Datum::Text("b".into())).await.is_err());
    transaction.rollback().await.expect("rollback refused tenant switch");

    admin.batch(&format!("RESET ROLE; ALTER TABLE {protected} OWNER TO {owner}; GRANT {owner} TO {name}; SET ROLE {name}"))
        .await.expect("give access to the owner role");
    assert!(verify_role(&admin, &catalog).await.is_err());
    admin.batch(&format!("RESET ROLE; REVOKE {owner} FROM {name}; ALTER ROLE {name} BYPASSRLS; SET ROLE {name}"))
        .await.expect("give bypass to the runtime role");
    assert!(verify_role(&admin, &catalog).await.is_err());
    admin.batch(&format!("RESET ROLE; ALTER TABLE {protected} NO FORCE ROW LEVEL SECURITY")).await.expect("change policy");
    assert!(verify_policies(&admin, &steps).await.is_err());
    admin.batch(&format!("DROP TABLE {protected}, {global}; DROP ROLE {name}, {owner}")).await.expect("test cleanup");
    admin.stop().await;
}
