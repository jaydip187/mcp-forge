//! The operator store: tenants, operator tokens and lookups made before a
//! request's tenant is known.
#![cfg(feature = "pg")]

use std::time::Duration;

use chrono::Utc;
use forge_core::{ProjectInput, TenantPolicy, TenantStatus};
use forge_store::{
    pg_test, ApiKeyInput, NewTenant, Store, StoreError, TenantPatch, OPERATOR_TOKEN_PREFIX,
};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn new_tenant(slug: &str) -> NewTenant {
    NewTenant {
        slug: slug.into(),
        name: format!("{slug} Inc"),
        external_ref: None,
        policy: TenantPolicy::default(),
        subdomain_enabled: true,
        inbound_choice: forge_core::InboundChoice::default(),
    }
}

/// A slug unique to this run, so tests can share the database.
fn slug(base: &str) -> String {
    format!("{base}-{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn store() -> Option<Store> {
    pg_test::store(NAME).await
}

#[tokio::test]
async fn create_get_list_tenants() {
    let Some(s) = store().await else { return };
    let op = s.operator();
    let prefix = slug("list");
    let mut made = Vec::new();
    for i in 0..3 {
        let t = op
            .create_tenant(
                &new_tenant(&format!("{prefix}-{i}")),
                &[1u8; 40],
                "local:test",
            )
            .await
            .unwrap();
        assert_eq!(t.status, TenantStatus::Active);
        made.push(t);
    }
    assert_eq!(op.get_tenant(made[1].id).await.unwrap(), made[1]);
    assert_eq!(op.tenant_by_slug(&made[2].slug).await.unwrap(), made[2]);
    let (key, kek) = op.tenant_data_key(made[0].id).await.unwrap();
    assert_eq!((key, kek.as_str()), (vec![1u8; 40], "local:test"));
    // Paging by slug: two, then the rest.
    let after = format!("{prefix}-");
    let (page, next) = op.list_tenants(Some(&after), 2).await.unwrap();
    assert_eq!(
        page.iter().map(|t| t.id).collect::<Vec<_>>(),
        [made[0].id, made[1].id]
    );
    let (rest, _) = op.list_tenants(next.as_deref(), 2).await.unwrap();
    assert_eq!(rest[0].id, made[2].id);
    // Update and status changes.
    let mut policy = TenantPolicy::default();
    policy.capabilities.run_sql = true;
    let t = op
        .update_tenant(
            made[0].id,
            &TenantPatch {
                name: Some("Renamed".into()),
                external_ref: Some(Some("cus_1".into())),
                policy: Some(policy.clone()),
                subdomain_enabled: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (t.name.as_str(), t.external_ref.as_deref()),
        ("Renamed", Some("cus_1"))
    );
    assert_eq!(t.policy, policy);
    let t = op
        .set_status(made[0].id, TenantStatus::Suspended)
        .await
        .unwrap();
    assert!(t.suspended_at.is_some());
    let t = op
        .set_status(made[0].id, TenantStatus::Active)
        .await
        .unwrap();
    assert!(t.suspended_at.is_none());
}

#[tokio::test]
async fn duplicate_slug_conflicts() {
    let Some(s) = store().await else { return };
    let op = s.operator();
    let sl = slug("dup");
    op.create_tenant(&new_tenant(&sl), &[0; 32], "k")
        .await
        .unwrap();
    let r = op.create_tenant(&new_tenant(&sl), &[0; 32], "k").await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    let r = op
        .create_tenant(&new_tenant("Bad Slug"), &[0; 32], "k")
        .await;
    assert!(matches!(r, Err(StoreError::Validation(_))), "{r:?}");
}

#[tokio::test]
async fn operator_token_roundtrip() {
    let Some(s) = store().await else { return };
    let op = s.operator();
    let name = slug("ci");
    let (tok, secret) = op
        .create_operator_token(&name, &["tenants:read"], None)
        .await
        .unwrap();
    assert!(secret.starts_with(OPERATOR_TOKEN_PREFIX));
    assert_eq!(tok.scopes, vec!["tenants:read".to_string()]);
    let found = op.find_operator_token(&secret).await.unwrap().unwrap();
    assert_eq!(found.id, tok.id);
    assert!(found.last_used_at.is_some());
    assert!(op
        .find_operator_token("mcpop_nope")
        .await
        .unwrap()
        .is_none());
    assert!(op.find_operator_token("garbage").await.unwrap().is_none());
    let (_, old) = op
        .create_operator_token(
            &slug("old"),
            &["tenants:read"],
            Some(Utc::now() - chrono::Duration::seconds(1)),
        )
        .await
        .unwrap();
    assert!(op.find_operator_token(&old).await.unwrap().is_none());
    let r = op
        .create_operator_token(&slug("x"), &["everything"], None)
        .await;
    assert!(matches!(r, Err(StoreError::Validation(_))), "{r:?}");
}

#[tokio::test]
async fn resolve_api_key_returns_owning_tenant() {
    let Some(s) = store().await else { return };
    let op = s.operator();
    let t = op
        .create_tenant(&new_tenant(&slug("keys")), &[0; 32], "k")
        .await
        .unwrap();
    let ts = s.tenant(t.id);
    let p = ts
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: None,
        })
        .await
        .unwrap();
    let (key, secret) = ts
        .create_api_key(
            p.id,
            &ApiKeyInput {
                name: "ci".into(),
                tools: None,
                expires_at: None,
            },
            None,
            None,
        )
        .await
        .unwrap();
    let (tenant, found) = op.resolve_api_key(&secret).await.unwrap().unwrap();
    assert_eq!((tenant, found.id), (t.id, key.id));
    assert_eq!(op.project_tenant(p.id).await.unwrap(), t.id);
    assert!(op.resolve_api_key("mcpf_unknown").await.unwrap().is_none());
    assert!(matches!(
        op.project_tenant(Uuid::new_v4()).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn purge_removes_tenant_data_after_grace() {
    let Some(s) = store().await else { return };
    let op = s.operator();
    let gone = op
        .create_tenant(&new_tenant(&slug("gone")), &[0; 32], "k")
        .await
        .unwrap();
    let kept = op
        .create_tenant(&new_tenant(&slug("kept")), &[0; 32], "k")
        .await
        .unwrap();
    for t in [&gone, &kept] {
        s.tenant(t.id)
            .create_project(&ProjectInput {
                name: "CRM".into(),
                slug: None,
            })
            .await
            .unwrap();
    }
    op.set_status(gone.id, TenantStatus::Deleting)
        .await
        .unwrap();
    op.set_status(kept.id, TenantStatus::Suspended)
        .await
        .unwrap();
    // Within the grace period nothing goes.
    op.purge_deleted(Duration::from_secs(3600)).await.unwrap();
    assert!(op.get_tenant(gone.id).await.is_ok());
    let n = op.purge_deleted(Duration::ZERO).await.unwrap();
    assert!(n >= 1);
    assert!(matches!(
        op.get_tenant(gone.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(s.tenant(gone.id).list_projects().await.unwrap().is_empty());
    assert_eq!(s.tenant(kept.id).list_projects().await.unwrap().len(), 1);
}
