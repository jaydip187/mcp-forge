//! A tenant's user check (hosted): the address of its own system that says
//! whether a person exists, and the wrapped secret requests are signed with.

use chrono::{DateTime, Utc};
use forge_core::TenantId;

use crate::{now, parse_id, OperatorStore, StoreError, TenantStore};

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

impl TenantStore {
    pub async fn user_check(&self) -> Result<Option<UserCheck>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let c = sqlx::query_as(
            "SELECT url, secret_wrapped, secret_kek, updated_at FROM tenant_user_check",
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(c)
    }

    /// Saves the address, with a new wrapped secret and its KEK id or, with
    /// `None`, keeping the one there is (not found without one).
    pub async fn put_user_check(
        &self,
        url: &str,
        new_secret: Option<(&[u8], &str)>,
    ) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        let done =
            match new_secret {
                Some((wrapped, kek)) => sqlx::query(
                    "INSERT INTO tenant_user_check (url, secret_wrapped, secret_kek, updated_at) \
                     VALUES ($1, $2, $3, $4) ON CONFLICT (tenant_id) DO UPDATE \
                     SET url = $1, secret_wrapped = $2, secret_kek = $3, updated_at = $4",
                )
                .bind(url)
                .bind(wrapped)
                .bind(kek)
                .bind(now())
                .execute(&mut *tx)
                .await?,
                None => {
                    sqlx::query("UPDATE tenant_user_check SET url = $1, updated_at = $2")
                        .bind(url)
                        .bind(now())
                        .execute(&mut *tx)
                        .await?
                }
            }
            .rows_affected();
        if done == 0 {
            return Err(StoreError::NotFound("user check"));
        }
        tx.commit().await?;
        Ok(())
    }

    /// Whether there was one to delete.
    pub async fn delete_user_check(&self) -> Result<bool, StoreError> {
        let mut tx = self.pg_tx().await?;
        let done = sqlx::query("DELETE FROM tenant_user_check")
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(done > 0)
    }
}

impl OperatorStore {
    pub async fn tenants_with_user_check(&self) -> Result<Vec<TenantId>, StoreError> {
        let ids: Vec<String> = sqlx::query_scalar("SELECT tenant_id FROM tenant_user_check")
            .fetch_all(self.pool())
            .await?;
        ids.iter().map(|id| Ok(TenantId(parse_id(id)?))).collect()
    }

    /// Every wrapped signing secret: (tenant id, wrapped, KEK id).
    pub async fn user_check_secrets(&self) -> Result<Vec<(String, Vec<u8>, String)>, StoreError> {
        Ok(
            sqlx::query_as("SELECT tenant_id, secret_wrapped, secret_kek FROM tenant_user_check")
                .fetch_all(self.pool())
                .await?,
        )
    }

    /// Replaces a wrapped secret if it is still `was`; false when it changed
    /// meanwhile.
    pub async fn set_user_check_secret(
        &self,
        tenant: &str,
        was: &[u8],
        wrapped: &[u8],
        kek: &str,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query(
            "UPDATE tenant_user_check SET secret_wrapped = $3, secret_kek = $4 \
             WHERE tenant_id = $1 AND secret_wrapped = $2",
        )
        .bind(tenant)
        .bind(was)
        .bind(wrapped)
        .bind(kek)
        .execute(self.pool())
        .await?
        .rows_affected()
            > 0)
    }
}
