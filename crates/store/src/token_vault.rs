//! Where upstream OAuth tokens are kept: per project self-hosted (the local
//! cipher), per person hosted (sealed with the tenant's data key, in the
//! hosted crate).

use std::future::Future;
use std::pin::Pin;

use uuid::Uuid;

use crate::{OAuthToken, StoreError, TenantStore};

pub type VaultFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, StoreError>> + Send + 'a>>;

/// Keeps the tokens of authorization-code configs. `person` is the
/// identity a token belongs to (hosted); self-hosted ignores it.
pub trait TokenVault: Send + Sync {
    /// Whether tokens belong to people rather than to the project.
    fn per_person(&self) -> bool;
    fn get<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
    ) -> VaultFuture<'a, Option<OAuthToken>>;
    fn put<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
        token: &'a OAuthToken,
    ) -> VaultFuture<'a, ()>;
    fn delete<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
    ) -> VaultFuture<'a, ()>;
}

/// Self-hosted: one connection per auth config, sealed with the local
/// cipher.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalTokens;

impl TokenVault for LocalTokens {
    fn per_person(&self) -> bool {
        false
    }
    fn get<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        _person: Option<Uuid>,
    ) -> VaultFuture<'a, Option<OAuthToken>> {
        Box::pin(store.get_oauth_token(auth))
    }
    fn put<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        _person: Option<Uuid>,
        token: &'a OAuthToken,
    ) -> VaultFuture<'a, ()> {
        Box::pin(store.put_oauth_token(auth, token))
    }
    fn delete<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        _person: Option<Uuid>,
    ) -> VaultFuture<'a, ()> {
        Box::pin(store.delete_oauth_token(auth))
    }
}

/// A person's token as stored in Postgres: values sealed by the caller.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedToken {
    pub access: Vec<u8>,
    pub refresh: Option<Vec<u8>>,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
    pub scope: Option<String>,
    pub connected_at: chrono::DateTime<chrono::Utc>,
    pub connected_by: Option<String>,
}

impl std::fmt::Debug for SealedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedToken")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "pg")]
impl TenantStore {
    /// The sealed token of `auth` for `person` (hosted).
    pub async fn person_token(
        &self,
        auth: Uuid,
        person: Uuid,
    ) -> Result<Option<SealedToken>, StoreError> {
        type Row = (
            String,
            Option<String>,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<String>,
            chrono::DateTime<chrono::Utc>,
            Option<String>,
        );
        let mut tx = self.pg_tx().await?;
        let row: Option<Row> = sqlx::query_as(
            "SELECT access_token, refresh_token, expires_at, scope, connected_at, connected_by \
             FROM oauth_tokens WHERE auth_config_id = $1 AND subject = $2",
        )
        .bind(auth.to_string())
        .bind(person.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let bytes = |s: &str| hex::decode(s).map_err(|_| StoreError::Corrupt("oauth token".into()));
        row.map(|(a, r, expires_at, scope, connected_at, connected_by)| {
            Ok(SealedToken {
                access: bytes(&a)?,
                refresh: r.as_deref().map(bytes).transpose()?,
                expires_at,
                scope,
                connected_at,
                connected_by,
            })
        })
        .transpose()
    }

    /// Stores (or replaces) `person`'s sealed token for `auth`.
    pub async fn put_person_token(
        &self,
        auth: Uuid,
        person: Uuid,
        t: &SealedToken,
    ) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query(
            "INSERT INTO oauth_tokens (auth_config_id, subject, access_token, refresh_token, \
             expires_at, scope, connected_at, connected_by, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now()) \
             ON CONFLICT (auth_config_id, subject) DO UPDATE SET \
             access_token = excluded.access_token, refresh_token = excluded.refresh_token, \
             expires_at = excluded.expires_at, scope = excluded.scope, \
             connected_at = excluded.connected_at, connected_by = excluded.connected_by, \
             updated_at = excluded.updated_at",
        )
        .bind(auth.to_string())
        .bind(person.to_string())
        .bind(hex::encode(&t.access))
        .bind(t.refresh.as_ref().map(hex::encode))
        .bind(t.expires_at)
        .bind(&t.scope)
        .bind(t.connected_at)
        .bind(&t.connected_by)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_person_token(&self, auth: Uuid, person: Uuid) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query("DELETE FROM oauth_tokens WHERE auth_config_id = $1 AND subject = $2")
            .bind(auth.to_string())
            .bind(person.to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
