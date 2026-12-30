//! Store for projects, tools, auth configs, DB connections and UI accounts:
//! SQLite for self-hosted installs, Postgres (feature `pg`) for hosted mode.
//!
//! Tenant-scoped methods are written once and run on either backend through
//! [`with_db!`]: SQL uses `$N` placeholders and portable types, and on
//! Postgres the transaction first sets `app.tenant_id`, which row-level
//! security filters on.

/// Runs `body` with `$conn` bound to a connection inside a transaction for
/// the tenant store `$ts`, committing if the body finishes (an early `?`
/// return rolls back). The body is expanded once per backend; inside it,
/// `PG` says which one. Errors propagate with `?` from the calling method.
macro_rules! with_db {
    ($ts:expr, |$conn:ident| $body:expr) => {{
        let ts__: &$crate::TenantStore = $ts;
        match &ts__.store.db {
            $crate::Db::Sqlite(pool) => {
                #[allow(dead_code)]
                const PG: bool = false;
                let mut tx = pool.begin().await?;
                let v = {
                    let $conn = &mut *tx;
                    $body
                };
                tx.commit().await?;
                v
            }
            #[cfg(feature = "pg")]
            $crate::Db::Pg { app, .. } => {
                #[allow(dead_code)]
                const PG: bool = true;
                let mut tx = app.begin().await?;
                $crate::pg::set_tenant(&mut tx, ts__.tenant).await?;
                let v = {
                    let $conn = &mut *tx;
                    $body
                };
                tx.commit().await?;
                v
            }
        }
    }};
}

// Write helpers shared by single writes and bundle/spec imports, as macros
// so each backend arm of `with_db!` expands its own copy.
macro_rules! write_tool {
    ($exec:expr, $tool:expr) => {{
        let tool: &forge_core::ToolDef = $tool;
    sqlx::query(
        "UPDATE tools SET name = $1, description = $2, kind = $3, auth_ref = $4, connection_ref = $5, enabled = $6, 
         tags = $7, source = $8, overrides = $9, response_shape = $10, require_approval = $11, updated_at = $12 
         WHERE project_id = $13 AND id = $14",
    )
    .bind(&tool.name)
    .bind(&tool.description)
    .bind($crate::to_json(&tool.kind))
    .bind(tool.kind.auth_ref().map(|id| id.to_string()))
    .bind(tool.kind.connection_ref().map(|id| id.to_string()))
    .bind(tool.enabled)
    .bind($crate::to_json(&tool.tags))
    .bind($crate::to_json(&tool.source))
    .bind($crate::to_json(&tool.overrides))
    .bind(&tool.response_shape)
    .bind(tool.require_approval)
    .bind(tool.updated_at)
    .bind(tool.project_id.to_string())
    .bind(tool.id.to_string())
    .execute($exec)
    .await
    .map_err(|e| $crate::on_unique(e, $crate::tools::name_taken(&tool.name)))?;
    }};
}

macro_rules! insert_tool {
    ($exec:expr, $tool:expr) => {{
        let tool: &forge_core::ToolDef = $tool;
    sqlx::query(
        "INSERT INTO tools (id, project_id, name, description, kind, auth_ref, connection_ref,          enabled, tags, source, overrides, response_shape, require_approval, created_at, updated_at)          VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
    )
    .bind(tool.id.to_string())
    .bind(tool.project_id.to_string())
    .bind(&tool.name)
    .bind(&tool.description)
    .bind($crate::to_json(&tool.kind))
    .bind(tool.kind.auth_ref().map(|id| id.to_string()))
    .bind(tool.kind.connection_ref().map(|id| id.to_string()))
    .bind(tool.enabled)
    .bind($crate::to_json(&tool.tags))
    .bind($crate::to_json(&tool.source))
    .bind($crate::to_json(&tool.overrides))
    .bind(&tool.response_shape)
    .bind(tool.require_approval)
    .bind(tool.created_at)
    .bind(tool.updated_at)
    .execute($exec)
    .await
    .map_err(|e| $crate::on_unique(e, $crate::tools::name_taken(&tool.name)))?;
    }};
}

macro_rules! insert_connection {
    ($exec:expr, $c:expr) => {{
        let c: &forge_core::DbConnection = $c;
    sqlx::query(
        "INSERT INTO db_connections (id, project_id, name, driver, dsn_ref, settings, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(c.id.to_string())
    .bind(c.project_id.to_string())
    .bind(&c.name)
    .bind(c.driver.as_str())
    .bind(c.dsn_ref.as_str())
    .bind($crate::to_json(&$crate::connections::ConnSettings::from(c)))
    .bind(c.created_at)
    .bind(c.updated_at)
    .execute($exec)
    .await
    .map_err(|e| $crate::on_unique(e, $crate::connections::name_taken(&c.name)))?;
    }};
}

mod api_keys;
mod audit;
mod auth;
#[cfg(feature = "pg")]
mod branding;
mod bundle;
#[cfg(feature = "pg")]
mod call_writer;
mod calls;
mod cipher;
mod connections;
mod context;
#[cfg(feature = "pg")]
mod domains;
#[cfg(feature = "pg")]
mod install_branding;
#[cfg(feature = "pg")]
mod local_accounts;
#[cfg(feature = "pg")]
pub mod managed_projects;
mod mcp_oauth;
mod oauth;
#[cfg(feature = "pg")]
mod operator;
#[cfg(feature = "pg")]
mod operator_accounts;
#[cfg(feature = "pg")]
mod pending_approvals;
#[cfg(feature = "pg")]
mod people;
#[cfg(feature = "pg")]
mod pg;
#[cfg(feature = "pg")]
#[doc(hidden)]
pub mod pg_test;
mod projects;
#[cfg(feature = "pg")]
mod rotation;
#[cfg(feature = "pg")]
mod secret_owners;
#[cfg(feature = "pg")]
mod secrets;
#[cfg(feature = "pg")]
mod signing;
mod specs;
#[cfg(feature = "pg")]
mod sync;
#[cfg(feature = "pg")]
mod templates;
mod tenant;
#[cfg(feature = "pg")]
mod tenant_users;
mod token_vault;
mod tools;
#[cfg(feature = "pg")]
mod usage;
#[cfg(feature = "pg")]
mod user_check;
#[cfg(feature = "pg")]
mod user_sign_in;
mod users;
#[cfg(feature = "pg")]
mod webhooks;

pub use api_keys::{key_hash, ApiKey, ApiKeyInput, KeyOwner, KEY_PREFIX};
pub use audit::MAX_AUDIT_PAGE;
#[cfg(feature = "pg")]
pub use branding::Logo;
pub use bundle::{BundleParts, BundleReport, BundleTool, ConflictPolicy};
#[cfg(feature = "pg")]
pub use call_writer::{write_calls, CallQueue, CallSink, CALL_BATCH};
pub use calls::{CallFilter, CallStat, MAX_CALL_PAGE};
#[cfg(feature = "pg")]
pub use domains::TenantDomain;
#[cfg(feature = "pg")]
pub use install_branding::BrandImageInfo;
#[cfg(feature = "pg")]
pub use local_accounts::{LinkKind, LocalAccount};
pub use mcp_oauth::{IssuedTokens, OAuthClient, OAuthGrant, ACCESS_PREFIX, REFRESH_PREFIX};
pub use oauth::{OAuthStatus, OAuthToken};
#[cfg(feature = "pg")]
pub use operator::{
    NewTenant, OperatorStore, OperatorToken, TenantPatch, HOME_REF, OPERATOR_SCOPES,
    OPERATOR_TOKEN_PREFIX,
};
#[cfg(feature = "pg")]
pub use operator_accounts::OperatorAccount;
#[cfg(feature = "pg")]
pub use pending_approvals::{
    ApprovalAnswer, NewPendingApproval, WaitingApproval, MAX_PENDING_APPROVALS,
};
#[cfg(feature = "pg")]
pub use people::{password_proof, MemberPatch, NewMember, MAX_ADMIN_AUDIT_PAGE};
#[cfg(feature = "pg")]
pub use pg::PgRoles;
#[cfg(feature = "pg")]
pub use rotation::{SealedRow, TenantKeys};
#[cfg(feature = "pg")]
pub use secret_owners::{OwnerChange, ProjectSecret, Seal, SecretOwners, PROVIDER_MANAGED};
#[cfg(feature = "pg")]
pub use secrets::{
    is_valid_secret_name, SecretInfo, SecretPlace, SecretRow, SecretVersion, SECRET_RESTORE_DAYS,
};
#[cfg(feature = "pg")]
pub use signing::SigningKeyRow;
pub use specs::{NewSpec, ReimportResult, SpecRecord};
#[cfg(feature = "pg")]
pub use sync::{SyncCounts, SyncReport, SyncTool, TemplateSync, STALE_INSTANCE};
#[cfg(feature = "pg")]
pub use templates::NewTemplate;
pub use tenant::TenantStore;
#[cfg(feature = "pg")]
pub use tenant_users::{valid_display_name, NewTenantUser, TenantUser, TenantUserPatch};
pub use token_vault::{LocalTokens, SealedToken, TokenVault, VaultFuture};
#[cfg(feature = "pg")]
pub use usage::{
    Granularity, UsageCursor, UsageQuery, UsageRow, LATENCY_BOUNDS_MS, MAX_USAGE_PAGE,
};
#[cfg(feature = "pg")]
pub use user_check::{ProjectCheck, UserCheck};
#[cfg(feature = "pg")]
pub use user_sign_in::{LoginMatch, SignIn};
pub use users::{Access, Backoff, ProjectPerson, Role, Session, User};
#[cfg(feature = "pg")]
pub use webhooks::{DueDelivery, WebhookEndpoint};

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, SubsecRound, Utc};
use forge_core::ValidationErrors;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use uuid::Uuid;

/// File name of the internal database inside the data directory.
pub const DB_FILE: &str = "mcp-forge.db";

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("{0}")]
    Conflict(String),
    /// `(tool key, field)`: local edits a release of a linked project no
    /// longer allows.
    #[error("{}", overrides_message(.0))]
    Overrides(Vec<(String, String)>),
    #[error("invalid input: {0}")]
    Validation(#[from] ValidationErrors),
    #[error("stored data is corrupt: {0}")]
    Corrupt(String),
    #[error("failed to create data directory {path}: {source}")]
    DataDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("{0} isn't available in hosted mode")]
    Unsupported(&'static str),
}

fn overrides_message(lost: &[(String, String)]) -> String {
    let list: Vec<String> = lost
        .iter()
        .map(|(tool, field)| format!("`{field}` of tool `{tool}`"))
        .collect();
    format!(
        "reset these local overrides, which the new version no longer allows, then retry: {}",
        list.join(", ")
    )
}

/// Maps a unique-constraint violation to `Conflict(msg)`; other errors pass through.
fn on_unique(e: sqlx::Error, msg: impl FnOnce() -> String) -> StoreError {
    match &e {
        sqlx::Error::Database(db) if db.is_unique_violation() => StoreError::Conflict(msg()),
        _ => StoreError::Db(e),
    }
}

/// Current time at millisecond precision, so values round-trip through SQLite unchanged.
fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(3)
}

fn parse_id(s: &str) -> Result<Uuid, StoreError> {
    Uuid::parse_str(s).map_err(|e| StoreError::Corrupt(format!("bad id {s:?}: {e}")))
}

fn from_json<T: serde::de::DeserializeOwned>(s: &str, what: &str) -> Result<T, StoreError> {
    serde_json::from_str(s).map_err(|e| StoreError::Corrupt(format!("bad {what} JSON: {e}")))
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("IR types always serialize")
}

/// The database behind a [`Store`].
#[derive(Clone, Debug)]
pub(crate) enum Db {
    Sqlite(SqlitePool),
    /// Hosted mode: `app` (row-level security applies) for tenant data,
    /// `operator` (bypasses it) for tenants and cross-tenant lookups.
    #[cfg(feature = "pg")]
    Pg {
        app: sqlx::PgPool,
        operator: sqlx::PgPool,
    },
}

#[derive(Clone, Debug)]
pub struct Store {
    pub(crate) db: Db,
    /// Encrypts stored OAuth tokens.
    cipher: std::sync::Arc<cipher::Cipher>,
    /// Hosted mode: where call rows go instead of a synchronous insert.
    #[cfg(feature = "pg")]
    call_sink: std::sync::Arc<std::sync::OnceLock<CallSink>>,
}

impl Store {
    /// Opens (creating if needed) the database in `data_dir` and runs pending migrations.
    pub async fn open(data_dir: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(data_dir).map_err(|source| StoreError::DataDir {
            path: data_dir.to_path_buf(),
            source,
        })?;
        let options = SqliteConnectOptions::new()
            .filename(data_dir.join(DB_FILE))
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let cipher = cipher::Cipher::load_or_create(data_dir)?;
        Self::connect(options, cipher).await
    }

    /// Opens a private in-memory database, mainly for tests.
    pub async fn open_in_memory() -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
        Self::connect(options, cipher::Cipher::ephemeral()).await
    }

    async fn connect(
        options: SqliteConnectOptions,
        cipher: cipher::Cipher,
    ) -> Result<Self, StoreError> {
        // A single connection keeps in-memory databases coherent; file-backed
        // stores get a small pool.
        let max = if options.get_filename() == Path::new(":memory:") {
            1
        } else {
            5
        };
        let pool = SqlitePoolOptions::new()
            .max_connections(max)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await?;
        tracing::debug!("store ready, migrations applied");
        Ok(Self {
            db: Db::Sqlite(pool),
            cipher: std::sync::Arc::new(cipher),
            #[cfg(feature = "pg")]
            call_sink: Default::default(),
        })
    }

    /// The SQLite pool of a self-hosted store (tests and maintenance).
    ///
    /// # Panics
    /// On a hosted (Postgres) store.
    pub fn pool(&self) -> &SqlitePool {
        match &self.db {
            Db::Sqlite(p) => p,
            #[cfg(feature = "pg")]
            Db::Pg { .. } => panic!("Store::pool on a hosted store"),
        }
    }

    /// The SQLite pool, or `Unsupported(what)` in hosted mode, for features
    /// hosted mode doesn't offer yet.
    pub(crate) fn sqlite(&self, what: &'static str) -> Result<&SqlitePool, StoreError> {
        match &self.db {
            Db::Sqlite(p) => {
                let _ = what;
                Ok(p)
            }
            #[cfg(feature = "pg")]
            Db::Pg { .. } => Err(StoreError::Unsupported(what)),
        }
    }

    /// True for a hosted (Postgres) store.
    pub fn is_hosted(&self) -> bool {
        !matches!(self.db, Db::Sqlite(_))
    }

    /// Cheap liveness check used by `/healthz`.
    pub async fn ping(&self) -> Result<(), StoreError> {
        match &self.db {
            Db::Sqlite(p) => {
                sqlx::query("SELECT 1").execute(p).await?;
            }
            #[cfg(feature = "pg")]
            Db::Pg { app, .. } => {
                sqlx::query("SELECT 1").execute(app).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod tests;
