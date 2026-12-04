//! The Postgres schema: row-level security everywhere it's needed, the app
//! role can't bypass it, and it has every column the SQLite schema has.
#![cfg(feature = "pg")]

use std::collections::{BTreeMap, BTreeSet};

use forge_store::pg_test;
use forge_store::Store;

const NAME: &str = env!("CARGO_CRATE_NAME");

#[tokio::test]
async fn every_tenant_table_forces_rls() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let rows: Vec<(String, bool, bool, i64)> = sqlx::query_as(
        "SELECT c.relname::text, c.relrowsecurity, c.relforcerowsecurity,
                (SELECT count(*) FROM pg_policy p WHERE p.polrelid = c.oid AND p.polname = 'tenant_isolation')
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relkind = 'r'
           AND EXISTS (SELECT 1 FROM information_schema.columns k
                       WHERE k.table_name = c.relname AND k.column_name = 'tenant_id')
           -- Operator-level tables that name a tenant but aren't tenant data.
           AND c.relname NOT IN ('tenant_domains', 'admin_audit')",
    )
    .fetch_all(pg_test::operator_pool(&store))
    .await
    .unwrap();
    assert!(rows.len() >= 15, "{rows:?}");
    let offenders: Vec<_> = rows
        .iter()
        .filter(|(_, rls, force, pol)| !(*rls && *force && *pol == 1))
        .collect();
    assert!(offenders.is_empty(), "{offenders:?}");
}

#[tokio::test]
async fn app_role_cannot_bypass_rls() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let (bypass,): (bool,) =
        sqlx::query_as("SELECT rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(pg_test::app_pool(&store))
            .await
            .unwrap();
    assert!(!bypass);
}

#[tokio::test]
async fn baseline_matches_sqlite_columns() {
    let Some(pg) = pg_test::store(NAME).await else {
        return;
    };
    let lite = Store::open_in_memory().await.unwrap();
    let lite_cols: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.name, p.name FROM sqlite_master m, pragma_table_info(m.name) p
         WHERE m.type = 'table' AND substr(m.name, 1, 1) <> '_' AND m.name NOT LIKE 'sqlite%'",
    )
    .fetch_all(lite.pool())
    .await
    .unwrap();
    let pg_cols: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns
         WHERE table_schema = 'public'",
    )
    .fetch_all(pg_test::operator_pool(&pg))
    .await
    .unwrap();
    let group = |v: Vec<(String, String)>| {
        let mut m: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (t, c) in v {
            m.entry(t).or_default().insert(c);
        }
        m
    };
    let (lite, pg) = (group(lite_cols), group(pg_cols));
    for (table, cols) in &lite {
        let have = pg
            .get(table)
            .unwrap_or_else(|| panic!("no Postgres table {table}"));
        let missing: Vec<_> = cols.difference(have).collect();
        assert!(missing.is_empty(), "{table} lacks {missing:?}");
    }
}
