//! A project's user check (hosted): the address of the product behind it that
//! says whether a person exists, and the wrapped secret requests are signed
//! with. It is set on the operator's own project and reaches every tenant
//! the project is shared with.

use chrono::{DateTime, Utc};
use forge_core::TenantId;
use uuid::Uuid;

use crate::{now, parse_id, OperatorStore, StoreError};

#[derive(Clone, sqlx::FromRow)]
pub struct UserCheck {
    pub url: String,
    pub secret_wrapped: Vec<u8>,
    pub secret_kek: String,
    pub updated_at: DateTime<Utc>,
}

impl std::fmt::Debug for UserCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserCheck")
            .field("url", &self.url)
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}

/// A tenant's project whose source has a check.
#[derive(Debug, Clone)]
pub struct ProjectCheck {
    /// The tenant's project, and what the tenant calls it.
    pub project_id: Uuid,
    pub project_name: String,
    /// The operator's project it comes from.
    pub source_slug: String,
    pub check: UserCheck,
}

#[derive(sqlx::FromRow)]
struct ProjectCheckRow {
    project_id: String,
    project_name: String,
    source_slug: String,
    #[sqlx(flatten)]
    check: UserCheck,
}

impl OperatorStore {
    pub async fn user_check(
        &self,
        home: TenantId,
        project: Uuid,
    ) -> Result<Option<UserCheck>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT url, secret_wrapped, secret_kek, updated_at FROM project_user_check \
             WHERE tenant_id = $1 AND project_id = $2",
        )
        .bind(home.0.to_string())
        .bind(project.to_string())
        .fetch_optional(self.pool())
        .await?)
    }

    /// Saves the address. `first_secret` (wrapped, with its KEK id) is used
    /// only when there was no check: whether it was.
    pub async fn save_user_check(
        &self,
        home: TenantId,
        project: Uuid,
        url: &str,
        first_secret: (&[u8], &str),
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "INSERT INTO project_user_check \
               (tenant_id, project_id, url, secret_wrapped, secret_kek, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (project_id) DO UPDATE SET url = $3, updated_at = $6 \
             RETURNING xmax = 0",
        )
        .bind(home.0.to_string())
        .bind(project.to_string())
        .bind(url)
        .bind(first_secret.0)
        .bind(first_secret.1)
        .bind(now())
        .fetch_one(self.pool())
        .await?)
    }

    /// Replaces the wrapped secret and nothing else.
    pub async fn replace_user_check_secret(
        &self,
        home: TenantId,
        project: Uuid,
        wrapped: &[u8],
        kek: &str,
    ) -> Result<(), StoreError> {
        let done = sqlx::query(
            "UPDATE project_user_check SET secret_wrapped = $3, secret_kek = $4, updated_at = $5 \
             WHERE tenant_id = $1 AND project_id = $2",
        )
        .bind(home.0.to_string())
        .bind(project.to_string())
        .bind(wrapped)
        .bind(kek)
        .bind(now())
        .execute(self.pool())
        .await?
        .rows_affected();
        if done == 0 {
            return Err(StoreError::NotFound("user check"));
        }
        Ok(())
    }

    /// Whether there was one to delete.
    pub async fn delete_user_check(
        &self,
        home: TenantId,
        project: Uuid,
    ) -> Result<bool, StoreError> {
        let done =
            sqlx::query("DELETE FROM project_user_check WHERE tenant_id = $1 AND project_id = $2")
                .bind(home.0.to_string())
                .bind(project.to_string())
                .execute(self.pool())
                .await?
                .rows_affected();
        Ok(done > 0)
    }

    /// The checks on what is shared with `tenant`, by its project names. One
    /// source is shared with a tenant at most once.
    pub async fn checks_for(&self, tenant: TenantId) -> Result<Vec<ProjectCheck>, StoreError> {
        let rows: Vec<ProjectCheckRow> = sqlx::query_as(
            "SELECT p.id AS project_id, p.name AS project_name, s.slug AS source_slug, \
               c.url, c.secret_wrapped, c.secret_kek, c.updated_at \
             FROM template_instances i \
             JOIN projects p ON p.tenant_id = i.tenant_id AND p.id = i.project_id \
             JOIN project_user_check c ON c.project_id = i.managed_source_id \
             JOIN projects s ON s.tenant_id = c.tenant_id AND s.id = c.project_id \
             WHERE i.tenant_id = $1 ORDER BY lower(p.name), p.id",
        )
        .bind(tenant.0.to_string())
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(ProjectCheck {
                    project_id: parse_id(&r.project_id)?,
                    project_name: r.project_name,
                    source_slug: r.source_slug,
                    check: r.check,
                })
            })
            .collect()
    }

    /// Every wrapped signing secret: (project id, wrapped, KEK id).
    pub async fn user_check_secrets(&self) -> Result<Vec<(String, Vec<u8>, String)>, StoreError> {
        Ok(
            sqlx::query_as("SELECT project_id, secret_wrapped, secret_kek FROM project_user_check")
                .fetch_all(self.pool())
                .await?,
        )
    }

    /// Replaces a wrapped secret if it is still `was`; false when it changed
    /// meanwhile.
    pub async fn set_user_check_secret(
        &self,
        project: &str,
        was: &[u8],
        wrapped: &[u8],
        kek: &str,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query(
            "UPDATE project_user_check SET secret_wrapped = $3, secret_kek = $4 \
             WHERE project_id = $1 AND secret_wrapped = $2",
        )
        .bind(project)
        .bind(was)
        .bind(wrapped)
        .bind(kek)
        .execute(self.pool())
        .await?
        .rows_affected()
            > 0)
    }
}
