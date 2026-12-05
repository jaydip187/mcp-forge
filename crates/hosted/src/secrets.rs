//! Resolving `sealed:NAME` references from the tenant's sealed secrets.

use std::sync::Arc;

use forge_core::{SecretCtx, SecretFuture, SecretRef, SecretResolver, TenantId};
use forge_store::Store;

use crate::dek::DekCache;
use crate::sealing::{open, seal};

/// What secret references hosted tenants may use.
#[derive(Debug, Clone, Copy, Default)]
pub struct SecretPolicy;

impl SecretPolicy {
    /// Only `sealed:` is allowed: `env:` and `keyring:` would read the
    /// operator's own environment and keyring.
    pub fn check_ref(r: &SecretRef) -> Result<(), String> {
        if r.scheme() == "sealed" {
            Ok(())
        } else {
            Err(NOT_SEALED.into())
        }
    }
}

const NOT_SEALED: &str = "only sealed: secrets are allowed in hosted mode";

/// Opens `sealed:` secrets of the tenant that owns the calling project.
#[derive(Clone)]
pub struct SealedSecretResolver {
    store: Store,
    deks: Arc<DekCache>,
}

impl std::fmt::Debug for SealedSecretResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedSecretResolver")
            .finish_non_exhaustive()
    }
}

impl SealedSecretResolver {
    pub fn new(store: Store, deks: Arc<DekCache>) -> Self {
        Self { store, deks }
    }

    /// Seals `value` with the tenant's key and stores it as the new active
    /// version of `name`. Returns the version.
    pub async fn put(
        &self,
        tenant: TenantId,
        name: &str,
        value: &str,
        created_by: Option<&str>,
    ) -> Result<i32, String> {
        // Writes always use the current key, never one cached from before a
        // rotation on another node (writes are rare; one unwrap each).
        self.deks.forget(tenant);
        let dek = self.deks.get(tenant).await?;
        self.store
            .tenant(tenant)
            .put_secret(
                name,
                |id, version| seal(&dek[..], tenant, id, version, value),
                created_by,
            )
            .await
            .map_err(|e| e.to_string())
    }

    async fn lookup(&self, ctx: &SecretCtx, r: &SecretRef) -> Result<String, String> {
        SecretPolicy::check_ref(r)?;
        let tenant = self
            .store
            .operator()
            .project_tenant(ctx.project_id)
            .await
            .map_err(|e| e.to_string())?;
        let name = r.name();
        let row = self
            .store
            .tenant(tenant)
            .active_secret(name)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("secret {name} isn't set"))?;
        let value = self.open_row(tenant, name, &row).await?;
        Ok(value.as_str().to_owned())
    }

    /// Opens a sealed row with the tenant's key, or the key from before its
    /// last rotation (a node that still had it cached may have sealed it).
    async fn open_row(
        &self,
        tenant: TenantId,
        name: &str,
        row: &forge_store::SecretRow,
    ) -> Result<zeroize::Zeroizing<String>, String> {
        let dek = self.deks.get(tenant).await?;
        let first = match open(&dek[..], tenant, row.id, row.version, &row.ciphertext) {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        // The cached key may predate a rotation on another node: read the
        // keys again, then try the current key and the previous one.
        self.deks.forget(tenant);
        let dek = self.deks.get(tenant).await?;
        if let Ok(v) = open(&dek[..], tenant, row.id, row.version, &row.ciphertext) {
            return Ok(v);
        }
        match self.deks.previous(tenant).await? {
            Some(prev) => open(&prev[..], tenant, row.id, row.version, &row.ciphertext)
                .map_err(|_| format!("secret {name}: {first}")),
            None => Err(format!("secret {name}: {first}")),
        }
    }

    /// Makes the previous version of `name` active again, as a new version
    /// (the value it replaces becomes the previous one). `None` when no
    /// previous version is kept.
    pub async fn restore_previous(
        &self,
        tenant: TenantId,
        name: &str,
        created_by: Option<&str>,
    ) -> Result<Option<i32>, String> {
        let ts = self.store.tenant(tenant);
        let Some(row) = ts.previous_secret(name).await.map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let value = self.open_row(tenant, name, &row).await?;
        self.put(tenant, name, value.as_str(), created_by)
            .await
            .map(Some)
    }
}

impl SecretResolver for SealedSecretResolver {
    fn resolve<'a>(&'a self, ctx: &'a SecretCtx, r: &'a SecretRef) -> SecretFuture<'a> {
        Box::pin(self.lookup(ctx, r))
    }
}
