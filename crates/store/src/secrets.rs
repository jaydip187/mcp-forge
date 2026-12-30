//! Sealed tenant secrets (hosted mode). The store keeps ciphertext only;
//! sealing and opening happen in forge-hosted with the tenant's data key.

use chrono::{DateTime, Utc};
use forge_core::{SecretOwner, ValidationErrors};
use serde::Serialize;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::secret_owners::{keep_owner, lock_project, owner_of, refuse_tenants_own};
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

/// Where a secret's value is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretPlace {
    /// The tenant's own secrets, shared by its projects.
    Tenant,
    /// The operator's values for one project of the tenant.
    Project(Uuid),
}

impl SecretPlace {
    fn table(self) -> &'static str {
        match self {
            Self::Tenant => "tenant_secrets",
            Self::Project(_) => "operator_secrets",
        }
    }

    /// The condition keeping a query to this place, taking
    /// [`project`](Self::project) as parameter `n`.
    pub(crate) fn scope(self, n: u8) -> String {
        match self {
            Self::Tenant => format!("${n}::text IS NULL"),
            Self::Project(_) => format!("project_id = ${n}"),
        }
    }

    pub(crate) fn project(self) -> Option<String> {
        match self {
            Self::Tenant => None,
            Self::Project(p) => Some(p.to_string()),
        }
    }
}

pub(crate) fn check_secret_name(name: &str) -> Result<(), StoreError> {
    check_secret_name_at("name", name)
}

/// [`check_secret_name`], reporting on `field`.
pub(crate) fn check_secret_name_at(field: &str, name: &str) -> Result<(), StoreError> {
    if !is_valid_secret_name(name) {
        return Err(ValidationErrors::single(
            field,
            "must be 1–64 characters of letters, digits, `_`, `.` or `-`",
        )
        .into());
    }
    Ok(())
}

fn row(found: Option<(String, i64, Vec<u8>)>) -> Result<Option<SecretRow>, StoreError> {
    found
        .map(|(id, version, ciphertext)| {
            Ok(SecretRow {
                id: parse_id(&id)?,
                version: i32::try_from(version)
                    .map_err(|_| StoreError::Corrupt("secret version".into()))?,
                ciphertext,
            })
        })
        .transpose()
}

/// Marks the auth configs and connections that use secret `name` as changed:
/// the tenant's secret in every project, the operator's value only in its own.
pub(crate) async fn touch_users(
    conn: &mut PgConnection,
    place: SecretPlace,
    name: &str,
    ts: DateTime<Utc>,
) -> Result<(), StoreError> {
    let reference = format!("sealed:{name}");
    for (table, column, json) in [
        ("auth_configs", "secret_ref", "kind"),
        ("db_connections", "dsn_ref", "settings"),
    ] {
        sqlx::query(&format!(
            "UPDATE {table} SET updated_at = $1 \
             WHERE ({column} = $2 OR strpos({json}, $3) > 0) AND {}",
            place.scope(4)
        ))
        .bind(ts)
        .bind(&reference)
        .bind(quoted(name))
        .bind(place.project())
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Stores a new version of `name` in `place` and makes it the active one.
pub(crate) async fn put_version(
    conn: &mut PgConnection,
    place: SecretPlace,
    name: &str,
    seal: impl FnOnce(Uuid, i32) -> Vec<u8>,
    created_by: Option<&str>,
) -> Result<i32, StoreError> {
    let (table, scope) = (place.table(), place.scope(2));
    let (current,): (i64,) = sqlx::query_as(&format!(
        "SELECT COALESCE(MAX(version), 0) FROM {table} WHERE name = $1 AND {scope}"
    ))
    .bind(name)
    .bind(place.project())
    .fetch_one(&mut *conn)
    .await?;
    let version = i32::try_from(current + 1)
        .map_err(|_| StoreError::Corrupt("secret version overflow".into()))?;
    // Keep the active value and the one before it (for calls in flight).
    sqlx::query(&format!(
        "DELETE FROM {table} WHERE name = $1 AND {scope} AND status = 'previous'"
    ))
    .bind(name)
    .bind(place.project())
    .execute(&mut *conn)
    .await?;
    let ts = now();
    sqlx::query(&format!(
        "UPDATE {table} SET status = 'previous', superseded_at = $3 \
         WHERE name = $1 AND {scope} AND status = 'active'"
    ))
    .bind(name)
    .bind(place.project())
    .bind(ts)
    .execute(&mut *conn)
    .await?;
    let id = Uuid::new_v4();
    let (column, param) = match place {
        SecretPlace::Tenant => ("", ""),
        SecretPlace::Project(_) => (", project_id", ", $7"),
    };
    let sql = format!(
        "INSERT INTO {table} (id, name, version, ciphertext, status, created_at, created_by{column}) \
         VALUES ($1, $2, $3, $4, 'active', $5, $6{param})"
    );
    let mut insert = sqlx::query(&sql)
        .bind(id.to_string())
        .bind(name)
        .bind(i64::from(version))
        .bind(seal(id, version))
        .bind(ts)
        .bind(created_by);
    if let Some(project) = place.project() {
        insert = insert.bind(project);
    }
    insert.execute(&mut *conn).await.map_err(|e| {
        crate::on_unique(e, || {
            format!("secret `{name}` changed at the same time; try again")
        })
    })?;
    touch_users(conn, place, name, ts).await?;
    Ok(version)
}

/// `kind`/`settings` JSON mentions the reference as a JSON string.
fn quoted(name: &str) -> String {
    format!("\"sealed:{name}\"")
}

impl TenantStore {
    pub(crate) async fn secrets_tx(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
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
        self.put_secret_in(SecretPlace::Tenant, name, seal, created_by)
            .await
    }

    /// [`put_secret`](Self::put_secret) in `place`. A project takes a value
    /// only for a name the operator owns there, which then stays the
    /// operator's until it is given to the tenant.
    pub async fn put_secret_in(
        &self,
        place: SecretPlace,
        name: &str,
        seal: impl FnOnce(Uuid, i32) -> Vec<u8>,
        created_by: Option<&str>,
    ) -> Result<i32, StoreError> {
        check_secret_name(name)?;
        let mut tx = self.secrets_tx().await?;
        if let SecretPlace::Project(project) = place {
            lock_project(&mut tx, project).await?;
            if owner_of(&mut tx, project, name).await? != SecretOwner::Operator {
                return Err(StoreError::Conflict(format!(
                    "secret `{name}` of this project is managed by the tenant"
                )));
            }
            refuse_tenants_own(&mut tx, project).await?;
            keep_owner(&mut tx, project, name, SecretOwner::Operator).await?;
        }
        let version = put_version(&mut tx, place, name, seal, created_by).await?;
        tx.commit().await?;
        Ok(version)
    }

    /// The active version of `name`, if it is set.
    pub async fn active_secret(&self, name: &str) -> Result<Option<SecretRow>, StoreError> {
        self.active_secret_in(SecretPlace::Tenant, name).await
    }

    /// The active version of `name` in `place`, if it is set there.
    pub async fn active_secret_in(
        &self,
        place: SecretPlace,
        name: &str,
    ) -> Result<Option<SecretRow>, StoreError> {
        self.secret_with_status(place, name, "active").await
    }

    /// The previous version of `name`, still sealed, if one is kept.
    pub async fn previous_secret(&self, name: &str) -> Result<Option<SecretRow>, StoreError> {
        self.previous_secret_in(SecretPlace::Tenant, name).await
    }

    /// [`previous_secret`](Self::previous_secret) in `place`.
    pub async fn previous_secret_in(
        &self,
        place: SecretPlace,
        name: &str,
    ) -> Result<Option<SecretRow>, StoreError> {
        self.secret_with_status(place, name, "previous").await
    }

    async fn secret_with_status(
        &self,
        place: SecretPlace,
        name: &str,
        status: &str,
    ) -> Result<Option<SecretRow>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let found = sqlx::query_as(&format!(
            "SELECT id, version, ciphertext FROM {} \
             WHERE name = $1 AND {} AND status = $3",
            place.table(),
            place.scope(2)
        ))
        .bind(name)
        .bind(place.project())
        .bind(status)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row(found)
    }

    /// The versions of `name` kept, newest first (empty if it isn't set).
    pub async fn secret_versions(&self, name: &str) -> Result<Vec<SecretVersion>, StoreError> {
        self.secret_versions_in(SecretPlace::Tenant, name).await
    }

    /// [`secret_versions`](Self::secret_versions) in `place`.
    pub async fn secret_versions_in(
        &self,
        place: SecretPlace,
        name: &str,
    ) -> Result<Vec<SecretVersion>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let rows: Vec<VersionRow> = sqlx::query_as(&format!(
            "SELECT version, status, created_at, created_by, superseded_at FROM {} \
             WHERE name = $1 AND {} ORDER BY version DESC",
            place.table(),
            place.scope(2)
        ))
        .bind(name)
        .bind(place.project())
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

    /// Removes every version of secret `name`; `false` if it wasn't set.
    /// Auth configs and connections that use it are touched, like
    /// [`put_secret`](Self::put_secret).
    pub async fn delete_secret(&self, name: &str) -> Result<bool, StoreError> {
        self.delete_secret_in(SecretPlace::Tenant, name).await
    }

    /// [`delete_secret`](Self::delete_secret) in `place`. The name keeps its
    /// owner.
    pub async fn delete_secret_in(
        &self,
        place: SecretPlace,
        name: &str,
    ) -> Result<bool, StoreError> {
        let mut tx = self.secrets_tx().await?;
        if let SecretPlace::Project(project) = place {
            lock_project(&mut tx, project).await?;
        }
        let gone = sqlx::query(&format!(
            "DELETE FROM {} WHERE name = $1 AND {}",
            place.table(),
            place.scope(2)
        ))
        .bind(name)
        .bind(place.project())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        touch_users(&mut tx, place, name, now()).await?;
        tx.commit().await?;
        Ok(gone > 0)
    }

    /// Every set secret with what uses it, by name. A project whose operator
    /// supplies the name doesn't use the tenant's.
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
                "SELECT name FROM auth_configs WHERE (secret_ref = $1 OR strpos(kind, $2) > 0) \
                   AND project_secret_owner(project_id, $3) = 'tenant' \
                 UNION SELECT name FROM db_connections \
                 WHERE (dsn_ref = $1 OR strpos(settings, $2) > 0) \
                   AND project_secret_owner(project_id, $3) = 'tenant' \
                 ORDER BY 1",
            )
            .bind(format!("sealed:{name}"))
            .bind(quoted(&name))
            .bind(&name)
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
