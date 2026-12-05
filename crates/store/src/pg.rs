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

/// What [`Store::pg_role_check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgRoles {
    pub app_bypasses_rls: bool,
    pub operator_bypasses_rls: bool,
    pub migrated: bool,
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
            call_sink: Default::default(),
        })
    }

    /// Sends call rows to `sink` from now on (see [`crate::write_calls`]).
    /// Only the first sink counts; `false` if one was already set.
    pub fn set_call_sink(&self, sink: crate::CallSink) -> bool {
        self.call_sink.set(sink).is_ok()
    }

    pub(crate) fn call_sink(&self) -> Option<&crate::CallSink> {
        self.call_sink.get()
    }

    /// Call rows dropped because the log's queue was full.
    pub fn calls_dropped(&self) -> u64 {
        self.call_sink.get().map_or(0, crate::CallSink::dropped)
    }

    /// Applies pending Postgres migrations up to and including `last`
    /// (tests of a migration on an older schema).
    pub async fn migrate_pg_until(owner_url: &str, last: i64) -> Result<(), StoreError> {
        let p = pool(owner_url, 1).await?;
        let m = sqlx::migrate::Migrator {
            migrations: PG_MIGRATOR
                .migrations
                .iter()
                .filter(|m| m.version <= last)
                .cloned()
                .collect::<Vec<_>>()
                .into(),
            ..sqlx::migrate::Migrator::DEFAULT
        };
        m.run(&p).await?;
        p.close().await;
        Ok(())
    }

    /// Applies pending Postgres migrations, connecting as the schema owner.
    pub async fn migrate_pg(owner_url: &str) -> Result<(), StoreError> {
        let p = pool(owner_url, 1).await?;
        PG_MIGRATOR.run(&p).await?;
        p.close().await;
        Ok(())
    }

    /// Whether the app and operator connections' roles bypass row-level
    /// security (the app's must not; the operator's must), and whether the
    /// schema is migrated.
    pub async fn pg_role_check(&self) -> Result<PgRoles, StoreError> {
        let Db::Pg { app, operator } = &self.db else {
            return Err(StoreError::Unsupported("the operator store"));
        };
        const Q: &str =
            "SELECT rolbypassrls OR rolsuper FROM pg_roles WHERE rolname = current_user";
        let (app_bypass,): (bool,) = sqlx::query_as(Q).fetch_one(app).await?;
        let (operator_bypass,): (bool,) = sqlx::query_as(Q).fetch_one(operator).await?;
        let (migrated,): (bool,) =
            sqlx::query_as("SELECT to_regclass('public.tenants') IS NOT NULL")
                .fetch_one(operator)
                .await?;
        Ok(PgRoles {
            app_bypasses_rls: app_bypass,
            operator_bypasses_rls: operator_bypass,
            migrated,
        })
    }

    /// The operator-role pool (bypasses row-level security).
    pub(crate) fn operator_pool(&self) -> Result<&sqlx::PgPool, StoreError> {
        match &self.db {
            Db::Pg { operator, .. } => Ok(operator),
            Db::Sqlite(_) => Err(StoreError::Unsupported("the operator store")),
        }
    }
}
