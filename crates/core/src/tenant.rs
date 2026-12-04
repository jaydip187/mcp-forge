//! Tenants: who owns a project in hosted mode. Self-hosted installs have one,
//! [`TenantId::LOCAL`].

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The owner of a set of projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TenantId(pub Uuid);

impl TenantId {
    /// The single tenant of a self-hosted install.
    pub const LOCAL: TenantId = TenantId(Uuid::nil());
}
