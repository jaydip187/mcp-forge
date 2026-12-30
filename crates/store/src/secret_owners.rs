//! Who owns each secret a project uses (hosted mode). A tenant-owned name is
//! read from the tenant's secrets, an operator-owned one from the operator's
//! values of that project, and neither ever stands in for the other.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use forge_core::{SecretOwner, ValidationErrors};
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::secrets::{check_secret_name_at, put_version, touch_users};
use crate::{now, SecretPlace, StoreError, TenantStore, SECRET_RESTORE_DAYS};

/// A project's owners.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretOwners {
    /// The owner of a name without one of its own.
    pub new: SecretOwner,
    pub named: BTreeMap<String, SecretOwner>,
}

impl SecretOwners {
    pub fn of(&self, name: &str) -> SecretOwner {
        self.named.get(name).copied().unwrap_or(self.new)
    }
}

/// A secret of a project, as listed: never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectSecret {
    pub name: String,
    pub owner: SecretOwner,
    pub set: bool,
    /// Whether an auth config or connection of the project refers to it.
    pub used: bool,
    /// This and the two below are told for operator values only.
    pub version: Option<i32>,
    pub set_at: Option<DateTime<Utc>>,
    /// Until when the previous version can be restored, if one is kept.
    pub restorable_until: Option<DateTime<Utc>>,
}

/// Seals a value, given the new row's id and version.
pub type Seal = Box<dyn FnOnce(Uuid, i32) -> Vec<u8> + Send>;

fn parse_owner(s: &str) -> Result<SecretOwner, StoreError> {
    s.parse().map_err(StoreError::Corrupt)
}

/// Locks the project against other owner and value changes, and returns its
/// owner for new secrets.
pub(crate) async fn lock_project(
    conn: &mut PgConnection,
    project: Uuid,
) -> Result<SecretOwner, StoreError> {
    let new: Option<String> =
        sqlx::query_scalar("SELECT new_secret_owner FROM projects WHERE id = $1 FOR UPDATE")
            .bind(project.to_string())
            .fetch_optional(conn)
            .await?;
    parse_owner(&new.ok_or(StoreError::NotFound("project"))?)
}

pub(crate) async fn owner_of(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
) -> Result<SecretOwner, StoreError> {
    let owner: String = sqlx::query_scalar("SELECT project_secret_owner($1, $2)")
        .bind(project.to_string())
        .bind(name)
        .fetch_one(conn)
        .await?;
    parse_owner(&owner)
}

/// Writes `owner` as the name's own, unless it has one already.
pub(crate) async fn keep_owner(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
    owner: SecretOwner,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO project_secret_owners (project_id, name, owner) VALUES ($1, $2, $3) \
         ON CONFLICT (project_id, name) DO NOTHING",
    )
    .bind(project.to_string())
    .bind(name)
    .bind(owner.as_str())
    .execute(conn)
    .await?;
    Ok(())
}

async fn read_owners(conn: &mut PgConnection, project: Uuid) -> Result<SecretOwners, StoreError> {
    let new: Option<String> =
        sqlx::query_scalar("SELECT new_secret_owner FROM projects WHERE id = $1")
            .bind(project.to_string())
            .fetch_optional(&mut *conn)
            .await?;
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, owner FROM project_secret_owners WHERE project_id = $1")
            .bind(project.to_string())
            .fetch_all(conn)
            .await?;
    Ok(SecretOwners {
        new: new
            .as_deref()
            .map(parse_owner)
            .transpose()?
            .unwrap_or_default(),
        named: rows
            .into_iter()
            .map(|(name, owner)| Ok((name, parse_owner(&owner)?)))
            .collect::<Result<_, StoreError>>()?,
    })
}

/// The secret names the project's auth configs and connections refer to.
async fn used_names(
    conn: &mut PgConnection,
    project: Uuid,
) -> Result<BTreeSet<String>, StoreError> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT substr(r.ref, 8) FROM ( \
           SELECT secret_ref AS ref FROM auth_configs WHERE project_id = $1 \
           UNION SELECT dsn_ref FROM db_connections WHERE project_id = $1) r \
         WHERE r.ref LIKE 'sealed:%'",
    )
    .bind(project.to_string())
    .fetch_all(conn)
    .await?;
    Ok(names.into_iter().collect())
}

/// Before the project's auth configs and connections change to refer to
/// `after` only: gives each name that loses its last user its current owner
/// as its own, so it comes back with it.
pub(crate) async fn keep_dropped_owners(
    conn: &mut PgConnection,
    project: Uuid,
    after: &BTreeSet<&str>,
) -> Result<(), StoreError> {
    for name in used_names(conn, project).await? {
        if !after.contains(name.as_str()) {
            let owner = owner_of(conn, project, &name).await?;
            keep_owner(conn, project, &name, owner).await?;
        }
    }
    Ok(())
}

/// The names with an active value in `place`.
async fn active_names(
    conn: &mut PgConnection,
    place: SecretPlace,
) -> Result<Vec<String>, StoreError> {
    let sql = match place {
        SecretPlace::Tenant => "SELECT name FROM tenant_secrets WHERE status = 'active'",
        SecretPlace::Project(_) => {
            "SELECT name FROM operator_secrets WHERE status = 'active' AND project_id = $1"
        }
    };
    let mut query = sqlx::query_scalar(sql);
    if let Some(project) = place.project() {
        query = query.bind(project);
    }
    Ok(query.fetch_all(conn).await?)
}

impl TenantStore {
    pub async fn secret_owners(&self, project: Uuid) -> Result<SecretOwners, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let owners = read_owners(&mut tx, project).await?;
        tx.commit().await?;
        Ok(owners)
    }

    /// The secrets the project uses and the operator-owned ones it no longer
    /// does, by name.
    pub async fn project_secrets(&self, project: Uuid) -> Result<Vec<ProjectSecret>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let owners = read_owners(&mut tx, project).await?;
        let used = used_names(&mut tx, project).await?;
        let theirs: BTreeSet<String> = active_names(&mut tx, SecretPlace::Tenant)
            .await?
            .into_iter()
            .collect();
        type Row = (String, i64, DateTime<Utc>, Option<DateTime<Utc>>);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT a.name, a.version, a.created_at, p.superseded_at FROM operator_secrets a \
             LEFT JOIN operator_secrets p ON p.project_id = a.project_id AND p.name = a.name \
               AND p.status = 'previous' \
             WHERE a.status = 'active' AND a.project_id = $1",
        )
        .bind(project.to_string())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mine: BTreeMap<String, _> = rows.into_iter().map(|r| (r.0.clone(), r)).collect();
        let mut names = used.clone();
        names.extend(
            owners
                .named
                .iter()
                .filter(|(_, o)| **o == SecretOwner::Operator)
                .map(|(n, _)| n.clone()),
        );
        Ok(names
            .into_iter()
            .map(|name| {
                let owner = owners.of(&name);
                let value = mine.get(&name).filter(|_| owner == SecretOwner::Operator);
                ProjectSecret {
                    set: match owner {
                        SecretOwner::Tenant => theirs.contains(&name),
                        SecretOwner::Operator => value.is_some(),
                    },
                    used: used.contains(&name),
                    version: value.map(|v| i32::try_from(v.1).unwrap_or(i32::MAX)),
                    set_at: value.map(|v| v.2),
                    restorable_until: value
                        .and_then(|v| v.3)
                        .map(|s| s + chrono::Duration::days(SECRET_RESTORE_DAYS)),
                    owner,
                    name,
                }
            })
            .collect())
    }

    /// Names that have a value for a project with these owners. `project` is
    /// `None` for one not made yet, which has no operator values.
    pub async fn set_secrets(
        &self,
        project: Option<Uuid>,
        owners: &SecretOwners,
    ) -> Result<BTreeSet<String>, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let mut set: BTreeSet<String> = active_names(&mut tx, SecretPlace::Tenant)
            .await?
            .into_iter()
            .filter(|n| owners.of(n) == SecretOwner::Tenant)
            .collect();
        if let Some(project) = project {
            let mine = active_names(&mut tx, SecretPlace::Project(project)).await?;
            set.extend(
                mine.into_iter()
                    .filter(|n| owners.of(n) == SecretOwner::Operator),
            );
        }
        tx.commit().await?;
        Ok(set)
    }

    /// Changes the project's owners and sets operator values, all or nothing.
    /// A new owner for new secrets leaves the names in use with the owner
    /// they had. A name given to the tenant loses the operator's value and
    /// its previous version. `values` are only for names the operator owns
    /// after the change.
    pub async fn save_secret_owners(
        &self,
        project: Uuid,
        new: Option<SecretOwner>,
        named: &BTreeMap<String, SecretOwner>,
        values: Vec<(String, Seal)>,
        by: Option<&str>,
    ) -> Result<(), StoreError> {
        for name in named.keys().chain(values.iter().map(|(n, _)| n)) {
            check_secret_name_at(&format!("secrets.{name}"), name)?;
        }
        let mut tx = self.secrets_tx().await?;
        let was = lock_project(&mut tx, project).await?;
        let ts = now();
        if let Some(new) = new.filter(|new| *new != was) {
            for name in used_names(&mut tx, project).await? {
                keep_owner(&mut tx, project, &name, was).await?;
            }
            sqlx::query("UPDATE projects SET new_secret_owner = $1 WHERE id = $2")
                .bind(new.as_str())
                .bind(project.to_string())
                .execute(&mut *tx)
                .await?;
        }
        let place = SecretPlace::Project(project);
        for (name, owner) in named {
            let before = owner_of(&mut tx, project, name).await?;
            sqlx::query(
                "INSERT INTO project_secret_owners (project_id, name, owner) VALUES ($1, $2, $3) \
                 ON CONFLICT (project_id, name) DO UPDATE SET owner = $3",
            )
            .bind(project.to_string())
            .bind(name)
            .bind(owner.as_str())
            .execute(&mut *tx)
            .await?;
            if *owner == SecretOwner::Tenant {
                sqlx::query("DELETE FROM operator_secrets WHERE project_id = $1 AND name = $2")
                    .bind(project.to_string())
                    .bind(name)
                    .execute(&mut *tx)
                    .await?;
            }
            // The value the project reads changed.
            if before != *owner {
                touch_users(&mut tx, place, name, ts).await?;
            }
        }
        for (name, seal) in values {
            if owner_of(&mut tx, project, &name).await? != SecretOwner::Operator {
                return Err(ValidationErrors::single(
                    format!("secrets.{name}.value"),
                    "only allowed for a secret you manage",
                )
                .into());
            }
            keep_owner(&mut tx, project, &name, SecretOwner::Operator).await?;
            put_version(&mut tx, place, &name, seal, by).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// An operator-owned secret in it, or new ones go to the operator.
    pub async fn provider_managed(&self, project: Uuid) -> Result<bool, StoreError> {
        let mut tx = self.secrets_tx().await?;
        let owners = read_owners(&mut tx, project).await?;
        tx.commit().await?;
        Ok(std::iter::once(&owners.new)
            .chain(owners.named.values())
            .any(|o| *o == SecretOwner::Operator))
    }
}
