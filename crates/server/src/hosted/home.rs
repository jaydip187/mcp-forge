//! The operator's home tenant ("My projects"): an ordinary tenant marked by
//! [`HOME_REF`], made at `serve` so the operator can build their own
//! projects without picking a tenant. Its projects answer at
//! `{base}/mcp/{project}` through the default-tenant routing.

use std::sync::Arc;

use forge_core::{
    Capabilities, EgressMode, EgressRule, InboundChoice, InboundPolicy, TenantPolicy,
};
use forge_store::{NewTenant, NewTenantUser, StoreError, HOME_REF};

use super::operator_api::{new_tenant, op_error_text, OpError};
use super::HostedState;

/// The home tenant's name.
pub const HOME_NAME: &str = "My projects";

/// Slugs tried for a new home tenant: `my-projects`, `my-projects-2`, … (`operator` is a reserved slug).
pub fn home_slug_candidates() -> impl Iterator<Item = String> {
    std::iter::once("my-projects".to_owned()).chain((2..).map(|n| format!("my-projects-{n}")))
}

/// Every capability on, public egress, sign-in by access key only.
fn home_policy() -> TenantPolicy {
    TenantPolicy {
        egress: EgressRule {
            mode: EgressMode::Public,
            hosts: Vec::new(),
        },
        capabilities: Capabilities {
            db_connections: true,
            curated_write: true,
            run_sql: true,
            http_tools: true,
        },
        inbound: InboundPolicy {
            oauth: false,
            external_jwt: false,
            api_key: true,
            key_max_days: None,
        },
        ..TenantPolicy::default()
    }
}

/// Finds or makes the home tenant and points `state.cfg` at it; returns its
/// slug. An upgraded install's `default_tenant` is home and nothing is made.
pub async fn ensure_home(state: &mut HostedState) -> anyhow::Result<String> {
    if let Some(t) = &state.cfg.default_tenant {
        return Ok(t.clone());
    }
    let op = state.store.operator();
    let slug = match op.tenant_by_external_ref(HOME_REF).await? {
        Some(t) => t.slug,
        None => create(state).await?,
    };
    ensure_owner(state, &slug).await?;
    let mut cfg = (*state.cfg).clone();
    cfg.default_tenant = Some(slug.clone());
    cfg.home_builtin = true;
    state.cfg = Arc::new(cfg);
    Ok(slug)
}

/// Login of the home tenant's user who owns the operator's access keys
/// (every hosted key acts for someone, and home has no people).
pub const OWNER_LOGIN: &str = "operator";

async fn ensure_owner(state: &HostedState, slug: &str) -> anyhow::Result<()> {
    let t = state.store.operator().tenant_by_slug(slug).await?;
    let ts = state.store.tenant(t.id);
    if ts
        .list_users()
        .await?
        .iter()
        .any(|u| u.login == OWNER_LOGIN)
    {
        return Ok(());
    }
    let new = NewTenantUser {
        login: OWNER_LOGIN.into(),
        display_name: "Operator".into(),
        projects: None,
    };
    match ts.add_user(&new, "mcp-forge").await {
        // Another replica added it at the same moment.
        Ok(_) | Err(StoreError::Conflict(_)) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

async fn create(state: &HostedState) -> anyhow::Result<String> {
    let op = state.store.operator();
    for slug in home_slug_candidates().take(100) {
        let new = NewTenant {
            slug: slug.clone(),
            name: HOME_NAME.into(),
            external_ref: Some(HOME_REF.into()),
            policy: home_policy(),
            subdomain_enabled: false,
            inbound_choice: InboundChoice {
                oauth: false,
                external_jwt: false,
                api_key: true,
            },
        };
        match new_tenant(&state.deks, &op, &new).await {
            Ok(t) => {
                tracing::info!(tenant = %t.slug, "made the operator's home tenant");
                return Ok(t.slug);
            }
            Err(OpError::Store(StoreError::Conflict(_))) => {
                // Another replica may have made it at the same moment.
                if let Some(t) = op.tenant_by_external_ref(HOME_REF).await? {
                    return Ok(t.slug);
                }
            }
            Err(e) => anyhow::bail!("making the home tenant: {}", op_error_text(&e)),
        }
    }
    anyhow::bail!("making the home tenant: no free slug from `my-projects` to `my-projects-100`")
}
