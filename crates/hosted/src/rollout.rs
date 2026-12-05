//! Which tenants a staged template rollout reaches before promotion.

use forge_core::Stage;
use ring::digest::{digest, SHA256};
use uuid::Uuid;

/// Whether the tenant is in the template's stage: a listed canary, or its
/// bucket — `sha256(template_id ‖ tenant_id)` mod 100 — is under
/// `percent`. Stable across nodes and restarts, and a larger percent keeps
/// every tenant a smaller one picked.
pub fn in_stage(template_id: Uuid, tenant_id: Uuid, tenant_slug: &str, stage: &Stage) -> bool {
    if stage.canaries.iter().any(|c| c == tenant_slug) {
        return true;
    }
    let mut input = [0u8; 32];
    input[..16].copy_from_slice(template_id.as_bytes());
    input[16..].copy_from_slice(tenant_id.as_bytes());
    let h = digest(&SHA256, &input);
    let mut first = [0u8; 8];
    first.copy_from_slice(&h.as_ref()[..8]);
    u64::from_be_bytes(first) % 100 < u64::from(stage.percent)
}
