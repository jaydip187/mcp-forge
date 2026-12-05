//! Rotating a tenant's data key on demand.
#![cfg(feature = "hosted")]

mod hosted_common;

use forge_core::{SecretCtx, SecretRef, SecretResolver as _, TenantId};
use hosted_common::{Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};

async fn secret(h: &Hosted, project: uuid::Uuid, name: &str) -> Result<String, String> {
    h.state
        .secrets
        .resolve(
            &SecretCtx {
                project_id: project,
            },
            &SecretRef::parse(&format!("sealed:{name}")).unwrap(),
        )
        .await
}

#[tokio::test]
async fn dek_rotation_keeps_secrets() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": "acme", "name": "Acme" }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({ "version": 1, "tools": [] }).to_string();
    h.ok(
        Method::POST,
        "/tenants/acme/projects?dry_run=false",
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    let project = h
        .state
        .store
        .tenant(tid)
        .get_project_by_slug("shop")
        .await
        .unwrap()
        .id;
    h.ok(
        Method::PUT,
        "/tenants/acme/secrets/key",
        json!({ "value": "v1" }),
    )
    .await;
    assert_eq!(secret(&h, project, "key").await.unwrap(), "v1");
    let old_key = h.state.deks.get(tid).await.unwrap();
    let op = h.state.store.operator();
    let (wrapped_before, _) = op.tenant_data_key(tid).await.unwrap();

    let r = h
        .ok(Method::POST, "/tenants/acme/rotate-key", Value::Null)
        .await;
    assert_eq!(r["secrets"], 1, "{r}");
    let (wrapped_after, _) = op.tenant_data_key(tid).await.unwrap();
    assert_ne!(wrapped_before, wrapped_after);
    // This node dropped its cached key: the secret opens with the new one.
    assert_ne!(&h.state.deks.get(tid).await.unwrap()[..], &old_key[..]);
    assert_eq!(secret(&h, project, "key").await.unwrap(), "v1");

    // A node that still had the old key writes a secret with it: readable.
    h.state
        .store
        .tenant(tid)
        .put_secret(
            "late",
            |id, v| forge_hosted::sealing::seal(&old_key[..], tid, id, v, "v2"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(secret(&h, project, "late").await.unwrap(), "v2");
    // The next rotation reseals it under the newest key.
    let r = h
        .ok(Method::POST, "/tenants/acme/rotate-key", Value::Null)
        .await;
    assert_eq!(r["secrets"], 2, "{r}");
    assert_eq!(secret(&h, project, "late").await.unwrap(), "v2");
    assert_eq!(secret(&h, project, "key").await.unwrap(), "v1");

    // Needs tenants:write.
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": "reader", "scopes": ["tenants:read"] }),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) = h
        .api(Method::POST, "/tenants/acme/rotate-key", &tok, Value::Null)
        .await;
    assert_eq!(s, 403);
    let _ = BOOT;
}

/// Another node: its own key cache over the same database.
fn other_node(
    h: &Hosted,
) -> (
    std::sync::Arc<forge_hosted::dek::DekCache>,
    forge_hosted::secrets::SealedSecretResolver,
) {
    let deks = std::sync::Arc::new(forge_hosted::dek::DekCache::new(
        h.state.deks.provider().clone(),
        h.state.store.operator(),
        forge_hosted::dek::DEK_TTL,
    ));
    let r = forge_hosted::secrets::SealedSecretResolver::new(h.state.store.clone(), deks.clone());
    (deks, r)
}

#[tokio::test]
async fn other_nodes_follow_a_rotation() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": "beta", "name": "Beta" }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({ "version": 1, "tools": [] }).to_string();
    h.ok(
        Method::POST,
        "/tenants/beta/projects?dry_run=false",
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    let project = h
        .state
        .store
        .tenant(tid)
        .get_project_by_slug("shop")
        .await
        .unwrap()
        .id;
    h.ok(
        Method::PUT,
        "/tenants/beta/secrets/key",
        json!({ "value": "v1" }),
    )
    .await;
    let ctx = SecretCtx {
        project_id: project,
    };
    let r = |n: &str| SecretRef::parse(&format!("sealed:{n}")).unwrap();

    // Node B reads the secret, so it caches the key from before.
    let (_b_deks, b) = other_node(&h);
    assert_eq!(b.resolve(&ctx, &r("key")).await.unwrap(), "v1");

    // Rotated twice on node A: B's cached key is neither current nor previous.
    for _ in 0..2 {
        h.ok(Method::POST, "/tenants/beta/rotate-key", Value::Null)
            .await;
    }
    assert_eq!(
        b.resolve(&ctx, &r("key")).await.unwrap(),
        "v1",
        "B reads resealed rows"
    );

    // A write on B lands under the current key, and survives another rotation.
    b.put(tid, "late", "v2", None).await.unwrap();
    h.ok(Method::POST, "/tenants/beta/rotate-key", Value::Null)
        .await;
    assert_eq!(secret(&h, project, "late").await.unwrap(), "v2");
    assert_eq!(b.resolve(&ctx, &r("late")).await.unwrap(), "v2");
    let _ = BOOT;
}
