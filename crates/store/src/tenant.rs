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
    tenant: TenantId,
}

impl TenantStore {
    pub fn tenant(&self) -> TenantId {
        self.tenant
    }
}

impl Store {
    /// The handle for the single tenant of a self-hosted install.
    pub fn local(&self) -> TenantStore {
        TenantStore {
            store: self.clone(),
            tenant: TenantId::LOCAL,
        }
    }
}
