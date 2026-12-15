//! The tenant-scoped handle every project read and write goes through.
//!
//! Self-hosted installs have one tenant, reached with [`Store::local`]. In
//! hosted mode each request gets a handle for its own tenant, so code that
//! touches project data can't forget to scope it.

use forge_core::TenantId;

use crate::Store;

/// Project data (projects, tools, auth configs, connections, specs,
/// resources, prompts, calls, audit, access keys, grants) for one tenant.
#[derive(Clone, Debug)]
pub struct TenantStore {
    pub(crate) store: Store,
    pub(crate) tenant: TenantId,
}

impl TenantStore {
    pub fn tenant(&self) -> TenantId {
        self.tenant
    }

    /// The tenant's ID in the operator's own system (`external_ref`), which
    /// tools can bind into queries. Always `None` on a self-hosted install.
    pub async fn external_ref(&self) -> Result<Option<String>, crate::StoreError> {
        if !self.store.is_hosted() {
            return Ok(None);
        }
        self.hosted_external_ref().await
    }

    #[cfg(not(feature = "pg"))]
    async fn hosted_external_ref(&self) -> Result<Option<String>, crate::StoreError> {
        Ok(None)
    }
}

impl Store {
    /// The handle for the single tenant of a self-hosted install.
    ///
    /// # Panics
    /// On a hosted store: every request there must name its tenant.
    pub fn local(&self) -> TenantStore {
        assert!(!self.is_hosted(), "Store::local on a hosted store");
        TenantStore {
            store: self.clone(),
            tenant: TenantId::LOCAL,
        }
    }

    /// The handle for one tenant of a hosted store.
    ///
    /// # Panics
    /// On a self-hosted store, which has only [`Store::local`].
    pub fn tenant(&self, tenant: TenantId) -> TenantStore {
        assert!(self.is_hosted(), "Store::tenant on a self-hosted store");
        TenantStore {
            store: self.clone(),
            tenant,
        }
    }
}
