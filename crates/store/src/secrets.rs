//! Sealed tenant secrets (hosted mode). The store keeps ciphertext only;
//! sealing and opening happen in forge-hosted with the tenant's data key.

use chrono::{DateTime, Utc};
use forge_core::ValidationErrors;
use serde::Serialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{now, parse_id, Db, StoreError, TenantStore};

/// The active version of a secret, still sealed.
#[derive(Clone)]
pub struct SecretRow {
    pub id: Uuid,
    pub version: i32,
    pub ciphertext: Vec<u8>,
}

impl std::fmt::Debug for SecretRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRow")
            .field("id", &self.id)
            .field("version", &self.version)
            .field(
                "ciphertext",
                &format_args!("<{} bytes>", self.ciphertext.len()),
            )
            .finish()
    }
}

/// What a secret listing shows: never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretInfo {
    pub name: String,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    /// Until when the previous version can be restored, if one is kept.
    pub restorable_until: Option<DateTime<Utc>>,
    /// Auth configs and connections that reference `sealed:{name}`.
    pub used_by: Vec<String>,
}

/// How long a replaced version can be restored.
pub const SECRET_RESTORE_DAYS: i64 = 7;

/// One version of a secret, as listed: never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretVersion {
    pub version: i32,
    /// `active` or `previous`.
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<String>,
    pub superseded_at: Option<DateTime<Utc>>,
    /// Until when a previous version can be restored.
    pub restorable_until: Option<DateTime<Utc>>,
}

/// version, status, created_at, created_by, superseded_at
type VersionRow = (
    i64,
    String,
    DateTime<Utc>,
    Option<String>,
    Option<DateTime<Utc>>,
);
/// name, version, created_at, the previous version's superseded_at
type ActiveRow = (String, i64, DateTime<Utc>, Option<DateTime<Utc>>);

/// `[A-Za-z0-9_.-]{1,64}`
pub fn is_valid_secret_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// `kind`/`settings` JSON mentions the reference as a JSON string.
fn quoted(name: &str) -> String {
    format!("\"sealed:{name}\"")
}

impl TenantStore {
    async fn secrets_tx(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
        let Db::Pg { app, .. } = &self.store.db else {
            return Err(
                ValidationErrors::single("secret", "sealed secrets need hosted mode").into(),
            );
        };
        let mut tx = app.begin().await?;
        crate::pg::set_tenant(&mut tx, self.tenant).await?;
        Ok(tx)
    }

    /// Stores a new version of secret `name` and makes it the active one.
    /// `seal` gets the new row's id and version and returns the ciphertext.
    /// Auth configs and connections that use the secret are touched, so
    /// cached tokens and published snapshots built from the old value go.
    pub async fn put_secret(
        &self,
        name: &str,
        seal: impl FnOnce(Uuid, i32) -> Vec<u8>,
        created_by: Option<&str>,
    ) -> Result<i32, StoreError> {
        if !is_valid_secret_name(name) {
            return Err(ValidationErrors::single(
                "name",
                "must be 1–64 characters of letters, digits, `_`, `.` or `-`",
            )
            .into());
        }
        let mut tx = self.secrets_tx().await?;
        let (current,): (i64,) =
            sqlx::query_as("SELECT COALESCE(MAX(version), 0) FROM tenant_secrets WHERE name = $1")
                .bind(name)
                .fetch_one(&mut *tx)
                .await?;
        let version = i32::try_from(current + 1)
            .map_err(|_| StoreError::Corrupt("secret version overflow".into()))?;
        // Keep the active value and the one before it (for calls in flight).
        sqlx::query("DELETE FROM tenant_secrets WHERE name = $1 AND status = 'previous'")
            .bind(name)
            .execute(&mut *tx)
            .await?;
        let ts = now();
        sqlx::query(
            "UPDATE tenant_secrets SET status = 'previous', superseded_at = $2              WHERE name = $1 AND status = 'active'",
        )
        .bind(name)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO tenant_secrets (id, name, version, ciphertext, status, created_at, created_by) \
             VALUES ($1, $2, $3, $4, 'active', $5, $6)",
        )
        .bind(id.to_string())
        .bind(name)
        .bind(i64::from(version))
        .bind(seal(id, version))
        .bind(ts)
        .bind(created_by)
        .execute(&mut *tx)
        .await
        .map_err(|e| crate::on_unique(e, || format!("secret `{name}` changed at the same time; try again")))?;
        let reference = format!("sealed:{name}");
        sqlx::query(
            "UPDATE auth_configs SET updated_at = $1 WHERE secret_ref = $2 OR strpos(kind, $3) > 0",
        )
        .bind(ts)
        .bind(&reference)
        .bind(quoted(name))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE db_connections SET updated_at = $1 WHERE dsn_ref = $2 OR strpos(settings, $3) > 0",
        )
        .bind(ts)
        .bind(&reference)
        .bind(quoted(name))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(version)
    }

    /// The active version of `name`, if it is set.
    pub async fn active_secret(&self, name: &str) -> Result<Option<SecretRow>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let row: Option<(String, i64, Vec<u8>)> = sqlx::query_as(
            "SELECT id, version, ciphertext FROM tenant_secrets WHERE name = $1 AND status = 'active'",
        )
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|(id, version, ciphertext)| {
            Ok(SecretRow {
                id: parse_id(&id)?,
                version: i32::try_from(version)
                    .map_err(|_| StoreError::Corrupt("secret version".into()))?,
                ciphertext,
            })
        })
        .transpose()
    }

    /// The versions of `name` kept, newest first (empty if it isn't set).
    pub async fn secret_versions(&self, name: &str) -> Result<Vec<SecretVersion>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let rows: Vec<VersionRow> =
            sqlx::query_as(
                "SELECT version, status, created_at, created_by, superseded_at FROM tenant_secrets                  WHERE name = $1 ORDER BY version DESC",
            )
            .bind(name)
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(rows
            .into_iter()
            .map(
                |(version, status, created_at, created_by, superseded_at)| SecretVersion {
                    version: i32::try_from(version).unwrap_or(i32::MAX),
                    restorable_until: (status == "previous")
                        .then(|| {
                            superseded_at.map(|s| s + chrono::Duration::days(SECRET_RESTORE_DAYS))
                        })
                        .flatten(),
                    status,
                    created_at,
                    created_by,
                    superseded_at,
                },
            )
            .collect())
    }

    /// The previous version of `name`, still sealed, if one is kept.
    pub async fn previous_secret(&self, name: &str) -> Result<Option<SecretRow>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let row: Option<(String, i64, Vec<u8>)> = sqlx::query_as(
            "SELECT id, version, ciphertext FROM tenant_secrets WHERE name = $1 AND status = 'previous'",
        )
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|(id, version, ciphertext)| {
            Ok(SecretRow {
                id: parse_id(&id)?,
                version: i32::try_from(version)
                    .map_err(|_| StoreError::Corrupt("secret version".into()))?,
                ciphertext,
            })
        })
        .transpose()
    }

    /// Removes every version of secret `name`; `false` if it wasn't set.
    /// Auth configs and connections that use it are touched, like
    /// [`put_secret`](Self::put_secret).
    pub async fn delete_secret(&self, name: &str) -> Result<bool, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let gone = sqlx::query("DELETE FROM tenant_secrets WHERE name = $1")
            .bind(name)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let ts = now();
        let reference = format!("sealed:{name}");
        sqlx::query(
            "UPDATE auth_configs SET updated_at = $1 WHERE secret_ref = $2 OR strpos(kind, $3) > 0",
        )
        .bind(ts)
        .bind(&reference)
        .bind(quoted(name))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE db_connections SET updated_at = $1 WHERE dsn_ref = $2 OR strpos(settings, $3) > 0",
        )
        .bind(ts)
        .bind(&reference)
        .bind(quoted(name))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(gone > 0)
    }

    /// Every set secret with what uses it, by name.
    pub async fn list_secrets(&self) -> Result<Vec<SecretInfo>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let rows: Vec<ActiveRow> = sqlx::query_as(
            "SELECT a.name, a.version, a.created_at, p.superseded_at FROM tenant_secrets a              LEFT JOIN tenant_secrets p ON p.name = a.name AND p.status = 'previous'              WHERE a.status = 'active' ORDER BY a.name",
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (name, version, created_at, superseded) in rows {
            let used: Vec<(String,)> = sqlx::query_as(
                "SELECT name FROM auth_configs WHERE secret_ref = $1 OR strpos(kind, $2) > 0 \
                 UNION SELECT name FROM db_connections WHERE dsn_ref = $1 OR strpos(settings, $2) > 0 \
                 ORDER BY 1",
            )
            .bind(format!("sealed:{name}"))
            .bind(quoted(&name))
            .fetch_all(&mut *tx)
            .await?;
            out.push(SecretInfo {
                name,
                version: i32::try_from(version).unwrap_or(i32::MAX),
                created_at,
                restorable_until: superseded
                    .map(|s| s + chrono::Duration::days(SECRET_RESTORE_DAYS)),
                used_by: used.into_iter().map(|(n,)| n).collect(),
            });
        }
        tx.commit().await?;
        Ok(out)
    }
}
