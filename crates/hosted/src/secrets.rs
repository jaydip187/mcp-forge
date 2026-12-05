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
        let dek = self.deks.get(tenant).await?;
        let value = match open(&dek[..], tenant, row.id, row.version, &row.ciphertext) {
            Ok(v) => v,
            // Sealed with the key from before a rotation (by a node that
            // still had it cached)?
            Err(e) => match self.deks.previous(tenant).await? {
                Some(prev) => open(&prev[..], tenant, row.id, row.version, &row.ciphertext)
                    .map_err(|_| format!("secret {name}: {e}"))?,
                None => return Err(format!("secret {name}: {e}")),
            },
        };
        Ok(value.as_str().to_owned())
    }
}

impl SecretResolver for SealedSecretResolver {
    fn resolve<'a>(&'a self, ctx: &'a SecretCtx, r: &'a SecretRef) -> SecretFuture<'a> {
        Box::pin(self.lookup(ctx, r))
    }
}
