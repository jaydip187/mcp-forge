//! Tenant branding (hosted): settings and the logo.

use forge_core::Branding;

use crate::{now, StoreError, TenantStore};

/// A stored logo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logo {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

impl TenantStore {
    /// The tenant's branding (defaults when nothing was set) and whether it
    /// has a logo.
    pub async fn branding(&self) -> Result<(Branding, bool), StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<(serde_json::Value, bool)> =
            sqlx::query_as("SELECT settings, logo IS NOT NULL FROM tenant_branding")
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        match row {
            Some((v, logo)) => Ok((
                serde_json::from_value(v)
                    .map_err(|e| StoreError::Corrupt(format!("tenant branding: {e}")))?,
                logo,
            )),
            None => Ok((Branding::default(), false)),
        }
    }

    pub async fn put_branding(&self, b: &Branding) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query(
            "INSERT INTO tenant_branding (settings, updated_at) VALUES ($1, $2) \
             ON CONFLICT (tenant_id) DO UPDATE SET settings = $1, updated_at = $2",
        )
        .bind(serde_json::to_value(b).map_err(|e| StoreError::Corrupt(e.to_string()))?)
        .bind(now())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn logo(&self) -> Result<Option<Logo>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<(Option<String>, Option<Vec<u8>>)> =
            sqlx::query_as("SELECT logo_type, logo FROM tenant_branding")
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(match row {
            Some((Some(content_type), Some(bytes))) => Some(Logo {
                content_type,
                bytes,
            }),
            _ => None,
        })
    }

    /// Stores a logo already checked by the caller (type from its bytes).
    pub async fn put_logo(&self, content_type: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query(
            "INSERT INTO tenant_branding (logo_type, logo, updated_at) VALUES ($1, $2, $3) \
             ON CONFLICT (tenant_id) DO UPDATE SET logo_type = $1, logo = $2, updated_at = $3",
        )
        .bind(content_type)
        .bind(bytes)
        .bind(now())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_logo(&self) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query("UPDATE tenant_branding SET logo_type = NULL, logo = NULL, updated_at = $1")
            .bind(now())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
