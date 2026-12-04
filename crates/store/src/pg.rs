//! Postgres backend (hosted mode): connecting, migrating and scoping a
//! transaction to a tenant.

use std::str::FromStr;
use std::time::Duration;

use forge_core::TenantId;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgConnection;

use crate::{cipher, Db, Store, StoreError};

static PG_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations-pg");

/// Scopes the current transaction to `tenant`: row-level security reads
/// `app.tenant_id`, and new rows take it as their `tenant_id`.
pub(crate) async fn set_tenant(
    conn: &mut PgConnection,
    tenant: TenantId,
) -> Result<(), StoreError> {
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(tenant.0.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

async fn pool(url: &str, max: u32) -> Result<sqlx::PgPool, StoreError> {
    let options = PgConnectOptions::from_str(url)?;
    Ok(PgPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(options)
        .await?)
}

impl Store {
    /// Opens a hosted store: `app_url` connects as `forge_app` (row-level
    /// security applies), `operator_url` as `forge_operator`. Migrations are
    /// not run; see [`Store::migrate_pg`].
    pub async fn open_pg(app_url: &str, operator_url: &str) -> Result<Self, StoreError> {
        let app = pool(app_url, 20).await?;
        let operator = pool(operator_url, 5).await?;
        Ok(Self {
            db: Db::Pg { app, operator },
            // Upstream OAuth tokens aren't stored in hosted mode yet.
            cipher: std::sync::Arc::new(cipher::Cipher::ephemeral()),
        })
    }

    /// Applies pending Postgres migrations, connecting as the schema owner.
    pub async fn migrate_pg(owner_url: &str) -> Result<(), StoreError> {
        let p = pool(owner_url, 1).await?;
        PG_MIGRATOR.run(&p).await?;
        p.close().await;
        Ok(())
    }

    /// The operator-role pool (bypasses row-level security).
    pub(crate) fn operator_pool(&self) -> Result<&sqlx::PgPool, StoreError> {
        match &self.db {
            Db::Pg { operator, .. } => Ok(operator),
            Db::Sqlite(_) => Err(StoreError::Unsupported("the operator store")),
        }
    }
}
