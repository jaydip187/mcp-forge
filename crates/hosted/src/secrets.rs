//! Resolving `sealed:NAME` references from sealed secrets: the tenant's, or
//! the operator's for the calling project, by who owns the name there.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use forge_core::{
    SecretCtx, SecretFuture, SecretOwner, SecretRef, SecretResolver, TenantId, WAITING_ON_PROVIDER,
};
use forge_store::{SecretPlace, Store};
use uuid::Uuid;
use zeroize::Zeroizing;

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

/// Opens `sealed:` secrets for the calling project.
#[derive(Clone)]
pub struct SealedSecretResolver {
    pub(crate) store: Store,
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
        let dek = self.current_key(tenant).await?;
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

    /// The tenant's key to seal with. Writes always use the current one, never
    /// one cached from before a rotation on another node (writes are rare; one
    /// unwrap each).
    pub(crate) async fn current_key(
        &self,
        tenant: TenantId,
    ) -> Result<Arc<Zeroizing<[u8; 32]>>, String> {
        self.deks.forget(tenant);
        self.deks.get(tenant).await
    }

    /// The tenant of `project` and who owns `name` there.
    async fn owner(&self, project: Uuid, name: &str) -> Result<(TenantId, SecretOwner), String> {
        let tenant = self
            .store
            .operator()
            .project_tenant(project)
            .await
            .map_err(|e| e.to_string())?;
        let owners = self
            .store
            .tenant(tenant)
            .secret_owners(project)
            .await
            .map_err(|e| e.to_string())?;
        Ok((tenant, owners.of(name)))
    }

    /// Errors reach the tenant: about a secret that isn't the tenant's, they
    /// say no more than who to wait for, and the reason is logged. Also says
    /// whether the secret isn't the tenant's.
    async fn lookup(&self, ctx: &SecretCtx, r: &SecretRef) -> (Result<String, String>, bool) {
        if let Err(e) = SecretPolicy::check_ref(r) {
            return (Err(e), false);
        }
        let name = r.name();
        let withheld = |why: String| {
            tracing::warn!(project = %ctx.project_id, error = why, "can't read secret {name}");
            WAITING_ON_PROVIDER.to_owned()
        };
        let (tenant, owner) = match self.owner(ctx.project_id, name).await {
            Ok(o) => o,
            Err(e) => return (Err(withheld(e)), true),
        };
        // Only the owner's place is read: neither value stands in for the other.
        match owner {
            SecretOwner::Tenant => (self.value(tenant, SecretPlace::Tenant, name).await, false),
            SecretOwner::Operator => {
                let place = SecretPlace::Project(ctx.project_id);
                let value = self.value(tenant, place, name).await;
                (value.map_err(withheld), true)
            }
        }
    }

    async fn value(
        &self,
        tenant: TenantId,
        place: SecretPlace,
        name: &str,
    ) -> Result<String, String> {
        let row = self
            .store
            .tenant(tenant)
            .active_secret_in(place, name)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("secret {name} isn't set"))?;
        let value = self.open_row(tenant, name, &row).await?;
        Ok(value.as_str().to_owned())
    }

    /// Opens a sealed row with the tenant's key, or the key from before its
    /// last rotation (a node that still had it cached may have sealed it).
    pub(crate) async fn open_row(
        &self,
        tenant: TenantId,
        name: &str,
        row: &forge_store::SecretRow,
    ) -> Result<Zeroizing<String>, String> {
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
        Box::pin(async move { self.lookup(ctx, r).await.0 })
    }

    fn resolve_hiding<'a>(
        &'a self,
        ctx: &'a SecretCtx,
        r: &'a SecretRef,
    ) -> Pin<Box<dyn Future<Output = (Result<String, String>, bool)> + Send + 'a>> {
        Box::pin(self.lookup(ctx, r))
    }

    fn hides_details<'a>(
        &'a self,
        ctx: &'a SecretCtx,
        r: &'a SecretRef,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            // When the owner can't be read, say no more than needed.
            !matches!(
                self.owner(ctx.project_id, r.name()).await,
                Ok((_, SecretOwner::Tenant))
            )
        })
    }
}
