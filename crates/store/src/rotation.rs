//! Tenant key rotation (hosted mode): rewrapping data keys under a new KEK
//! and replacing a tenant's data key with its secrets resealed.

use forge_core::TenantId;
use uuid::Uuid;

use crate::{parse_id, OperatorStore, StoreError};

/// The tables holding values sealed with tenants' data keys.
const SEALED_TABLES: [&str; 2] = ["tenant_secrets", "operator_secrets"];

/// A tenant's wrapped data keys.
#[derive(Clone)]
pub struct TenantKeys {
    pub tenant: TenantId,
    pub current: (Vec<u8>, String),
    pub previous: Option<(Vec<u8>, String)>,
}

/// One sealed secret row of any status.
#[derive(Clone)]
pub struct SealedRow {
    pub id: Uuid,
    pub name: String,
    pub version: i32,
    pub ciphertext: Vec<u8>,
}

/// id, data_key, data_key_kek, previous_data_key, previous_data_key_kek
type KeyRow = (String, Vec<u8>, String, Option<Vec<u8>>, Option<String>);

fn tid(s: &str) -> Result<TenantId, StoreError> {
    parse_id(s).map(TenantId)
}

impl OperatorStore {
    pub async fn tenant_keys(&self) -> Result<Vec<TenantKeys>, StoreError> {
        let rows: Vec<KeyRow> = sqlx::query_as(
            "SELECT id, data_key, data_key_kek, previous_data_key, previous_data_key_kek \
                 FROM tenants ORDER BY id",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|(id, k, kek, pk, pkek)| {
                Ok(TenantKeys {
                    tenant: tid(&id)?,
                    current: (k, kek),
                    previous: pk.zip(pkek),
                })
            })
            .collect()
    }

    /// The tenant's previous data key, after a rotation.
    pub async fn tenant_previous_key(
        &self,
        id: TenantId,
    ) -> Result<Option<(Vec<u8>, String)>, StoreError> {
        let row: Option<(Option<Vec<u8>>, Option<String>)> = sqlx::query_as(
            "SELECT previous_data_key, previous_data_key_kek FROM tenants WHERE id = $1",
        )
        .bind(id.0.to_string())
        .fetch_optional(self.pool())
        .await?;
        let (k, kek) = row.ok_or(StoreError::NotFound("tenant"))?;
        Ok(k.zip(kek))
    }

    /// Stores rewrapped keys, unless the current key changed since it was
    /// read (`was`); whether it was stored.
    pub async fn set_wrapped_keys(
        &self,
        id: TenantId,
        was: &[u8],
        current: &(Vec<u8>, String),
        previous: Option<&(Vec<u8>, String)>,
    ) -> Result<bool, StoreError> {
        let n = sqlx::query(
            "UPDATE tenants SET data_key = $3, data_key_kek = $4, \
             previous_data_key = $5, previous_data_key_kek = $6 \
             WHERE id = $1 AND data_key = $2",
        )
        .bind(id.0.to_string())
        .bind(was)
        .bind(&current.0)
        .bind(&current.1)
        .bind(previous.map(|p| p.0.clone()))
        .bind(previous.map(|p| p.1.clone()))
        .execute(self.pool())
        .await?
        .rows_affected();
        Ok(n == 1)
    }

    /// Every sealed secret row of the tenant, active and previous, its own
    /// and the operator's.
    pub async fn sealed_rows(&self, id: TenantId) -> Result<Vec<SealedRow>, StoreError> {
        let rows: Vec<(String, String, i64, Vec<u8>)> = sqlx::query_as(
            "SELECT id, name, version, ciphertext FROM tenant_secrets WHERE tenant_id = $1 \
             UNION ALL \
             SELECT id, name, version, ciphertext FROM operator_secrets WHERE tenant_id = $1",
        )
        .bind(id.0.to_string())
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|(rid, name, version, ciphertext)| {
                Ok(SealedRow {
                    id: parse_id(&rid)?,
                    name,
                    version: i32::try_from(version)
                        .map_err(|_| StoreError::Corrupt("secret version".into()))?,
                    ciphertext,
                })
            })
            .collect()
    }

    /// Makes `new` the tenant's data key (the current one becomes the
    /// previous) and stores the resealed secrets, in one transaction. Fails
    /// with a conflict when the key or any secret changed meanwhile.
    pub async fn rotate_data_key(
        &self,
        id: TenantId,
        was: &[u8],
        new: &(Vec<u8>, String),
        resealed: &[(Uuid, Vec<u8>, Vec<u8>)],
    ) -> Result<(), StoreError> {
        let conflict = || {
            StoreError::Conflict(
                "the workspace's secrets changed during the rotation; try again".into(),
            )
        };
        let mut tx = self.pool().begin().await?;
        let t = id.0.to_string();
        let (current,): (Vec<u8>,) =
            sqlx::query_as("SELECT data_key FROM tenants WHERE id = $1 FOR UPDATE")
                .bind(&t)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(StoreError::NotFound("tenant"))?;
        if current != was {
            return Err(conflict());
        }
        for (rid, old, sealed) in resealed {
            let mut n = 0;
            // Row ids are unique across both tables.
            for table in SEALED_TABLES {
                n += sqlx::query(&format!(
                    "UPDATE {table} SET ciphertext = $4 \
                     WHERE tenant_id = $1 AND id = $2 AND ciphertext = $3"
                ))
                .bind(&t)
                .bind(rid.to_string())
                .bind(old)
                .bind(sealed)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            }
            if n != 1 {
                return Err(conflict());
            }
        }
        let ids: Vec<String> = resealed.iter().map(|r| r.0.to_string()).collect();
        for table in SEALED_TABLES {
            let (others,): (i64,) = sqlx::query_as(&format!(
                "SELECT count(*) FROM {table} WHERE tenant_id = $1 AND NOT (id = ANY($2))"
            ))
            .bind(&t)
            .bind(&ids)
            .fetch_one(&mut *tx)
            .await?;
            if others != 0 {
                return Err(conflict());
            }
        }
        sqlx::query(
            "UPDATE tenants SET previous_data_key = data_key, previous_data_key_kek = data_key_kek, \
             data_key = $2, data_key_kek = $3 WHERE id = $1",
        )
        .bind(&t)
        .bind(&new.0)
        .bind(&new.1)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

impl OperatorStore {
    /// Deletes previous secret versions replaced before `before`.
    pub async fn prune_superseded_secrets(
        &self,
        before: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, StoreError> {
        let mut gone = 0;
        for table in SEALED_TABLES {
            gone += sqlx::query(&format!(
                "DELETE FROM {table} WHERE status = 'previous' AND superseded_at < $1"
            ))
            .bind(before)
            .execute(self.pool())
            .await?
            .rows_affected();
        }
        Ok(gone)
    }
}
