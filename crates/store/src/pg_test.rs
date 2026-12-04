//! Postgres fixtures for tests in any crate. Needs `MCP_FORGE_PG_ADMIN_URL`
//! (a superuser URL); without it, tests get `None` and skip.
//!
//! Each test binary gets its own database, `mcp_forge_test_<name>`, dropped
//! and recreated on first use, and the `forge_app` / `forge_operator` roles
//! (password `forge_test`) are created if missing.

use std::str::FromStr;

use forge_core::TenantId;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use crate::Store;

pub const ADMIN_URL_VAR: &str = "MCP_FORGE_PG_ADMIN_URL";
const ROLE_PASSWORD: &str = "forge_test";

static SETUP: tokio::sync::OnceCell<Result<(), String>> = tokio::sync::OnceCell::const_new();

fn admin() -> Option<PgConnectOptions> {
    let url = std::env::var(ADMIN_URL_VAR)
        .ok()
        .filter(|u| !u.is_empty())?;
    Some(PgConnectOptions::from_str(&url).expect("MCP_FORGE_PG_ADMIN_URL is a postgres URL"))
}

fn db_name(binary: &str) -> String {
    let clean: String = binary
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("mcp_forge_test_{clean}")
}

async fn setup(admin: &PgConnectOptions, db: &str) -> Result<(), String> {
    let e = |e: sqlx::Error| e.to_string();
    let mut c = admin.connect().await.map_err(e)?;
    for (role, bypass) in [
        ("forge_app", "NOBYPASSRLS"),
        ("forge_operator", "BYPASSRLS"),
    ] {
        let exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM pg_roles WHERE rolname = $1")
            .bind(role)
            .fetch_optional(&mut c)
            .await
            .map_err(e)?;
        if exists.is_none() {
            // Another test binary may create it at the same moment.
            let _ = sqlx::query(&format!(
                "CREATE ROLE {role} LOGIN PASSWORD '{ROLE_PASSWORD}' {bypass}"
            ))
            .execute(&mut c)
            .await;
        }
    }
    sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .execute(&mut c)
        .await
        .map_err(e)?;
    sqlx::query(&format!("CREATE DATABASE {db}"))
        .execute(&mut c)
        .await
        .map_err(e)?;
    c.close().await.map_err(e)?;
    let owner = admin.clone().database(db).to_url_lossy().to_string();
    Store::migrate_pg(&owner).await.map_err(|e| e.to_string())
}

fn role_url(admin: &PgConnectOptions, db: &str, role: &str) -> String {
    admin
        .clone()
        .database(db)
        .username(role)
        .password(ROLE_PASSWORD)
        .to_url_lossy()
        .to_string()
}

/// A hosted store on this test binary's database, or `None` (with a note on
/// stderr) when `MCP_FORGE_PG_ADMIN_URL` isn't set. `binary` names the
/// database; pass `env!("CARGO_CRATE_NAME")`.
pub async fn store(binary: &str) -> Option<Store> {
    let Some(admin) = admin() else {
        eprintln!("skipped: {ADMIN_URL_VAR} not set");
        return None;
    };
    let db = db_name(binary);
    SETUP
        .get_or_init(|| setup(&admin, &db))
        .await
        .as_ref()
        .expect("setting up the Postgres test database");
    Some(
        Store::open_pg(
            &role_url(&admin, &db, "forge_app"),
            &role_url(&admin, &db, "forge_operator"),
        )
        .await
        .expect("connecting to the Postgres test database"),
    )
}

/// The URL of this binary's test database for `role` (startup checks).
pub fn url_for(binary: &str, role: &str) -> Option<String> {
    admin().map(|a| role_url(&a, &db_name(binary), role))
}

/// Creates a tenant with a random slug and a dummy data key.
pub async fn new_tenant(store: &Store) -> TenantId {
    let id = Uuid::new_v4();
    let slug = format!("t{}", &id.simple().to_string()[..12]);
    sqlx::query(
        "INSERT INTO tenants (id, slug, name, status, data_key, data_key_kek, created_at, updated_at) \
         VALUES ($1, $2, $2, 'active', $3, 'test', now(), now())",
    )
    .bind(id.to_string())
    .bind(&slug)
    .bind(vec![0u8; 32])
    .execute(store.operator_pool().expect("hosted store"))
    .await
    .expect("creating a test tenant");
    TenantId(id)
}

/// The pool connected as `forge_app` (row-level security applies).
pub fn app_pool(store: &Store) -> &sqlx::PgPool {
    match &store.db {
        crate::Db::Pg { app, .. } => app,
        crate::Db::Sqlite(_) => panic!("not a hosted store"),
    }
}

/// The pool connected as `forge_operator` (bypasses row-level security).
pub fn operator_pool(store: &Store) -> &sqlx::PgPool {
    store.operator_pool().expect("hosted store")
}
