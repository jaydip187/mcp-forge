//! Operator signing keys for identity assertions.

use chrono::{DateTime, Utc};

use crate::{OperatorStore, StoreError};

/// A signing key as stored: the private key still wrapped.
#[derive(Clone)]
pub struct SigningKeyRow {
    pub kid: String,
    pub private_key: Vec<u8>,
    pub private_key_kek: String,
}

impl std::fmt::Debug for SigningKeyRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningKeyRow")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

impl OperatorStore {
    /// The key new assertions are signed with, if one exists.
    pub async fn active_signing_key(&self) -> Result<Option<SigningKeyRow>, StoreError> {
        let row: Option<(String, Vec<u8>, String)> = sqlx::query_as(
            "SELECT kid, private_key, private_key_kek FROM signing_keys WHERE retired_at IS NULL",
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(
            row.map(|(kid, private_key, private_key_kek)| SigningKeyRow {
                kid,
                private_key,
                private_key_kek,
            }),
        )
    }

    /// Adds a key. With `retire`, the active key (if any) is retired first;
    /// without, nothing is added when a key is already active (two nodes
    /// creating the first key at once). True when the key was added.
    pub async fn add_signing_key(
        &self,
        row: &SigningKeyRow,
        public_jwk: &serde_json::Value,
        retire: bool,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('forge-signing-keys'))")
            .execute(&mut *tx)
            .await?;
        if retire {
            sqlx::query("UPDATE signing_keys SET retired_at = $1 WHERE retired_at IS NULL")
                .bind(now)
                .execute(&mut *tx)
                .await?;
        } else {
            let active: Option<String> =
                sqlx::query_scalar("SELECT kid FROM signing_keys WHERE retired_at IS NULL")
                    .fetch_optional(&mut *tx)
                    .await?;
            if active.is_some() {
                return Ok(false);
            }
        }
        sqlx::query(
            "INSERT INTO signing_keys (kid, private_key, private_key_kek, public_jwk, created_at) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&row.kid)
        .bind(&row.private_key)
        .bind(&row.private_key_kek)
        .bind(public_jwk)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Public JWKs to publish: the active key and keys retired after
    /// `retired_after`, newest first.
    pub async fn published_signing_keys(
        &self,
        retired_after: DateTime<Utc>,
    ) -> Result<Vec<serde_json::Value>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT public_jwk FROM signing_keys \
             WHERE retired_at IS NULL OR retired_at > $1 ORDER BY created_at DESC",
        )
        .bind(retired_after)
        .fetch_all(self.pool())
        .await?)
    }

    /// Every key's wrapped private key, for a KEK change.
    pub async fn signing_keys_wrapped(&self) -> Result<Vec<SigningKeyRow>, StoreError> {
        let rows: Vec<(String, Vec<u8>, String)> =
            sqlx::query_as("SELECT kid, private_key, private_key_kek FROM signing_keys")
                .fetch_all(self.pool())
                .await?;
        Ok(rows
            .into_iter()
            .map(|(kid, private_key, private_key_kek)| SigningKeyRow {
                kid,
                private_key,
                private_key_kek,
            })
            .collect())
    }

    /// Replaces a key's wrapped private key if it is still `was`.
    pub async fn set_signing_key_wrapped(
        &self,
        kid: &str,
        was: &[u8],
        wrapped: &[u8],
        kek: &str,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query(
            "UPDATE signing_keys SET private_key = $3, private_key_kek = $4 \
             WHERE kid = $1 AND private_key = $2",
        )
        .bind(kid)
        .bind(was)
        .bind(wrapped)
        .bind(kek)
        .execute(self.pool())
        .await?
        .rows_affected()
            == 1)
    }

    /// Deletes keys retired before `before`.
    pub async fn purge_retired_signing_keys(
        &self,
        before: DateTime<Utc>,
    ) -> Result<u64, StoreError> {
        Ok(
            sqlx::query("DELETE FROM signing_keys WHERE retired_at < $1")
                .bind(before)
                .execute(self.pool())
                .await?
                .rows_affected(),
        )
    }
}
