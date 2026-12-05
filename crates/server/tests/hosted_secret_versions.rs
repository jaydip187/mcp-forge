//! Secret versions: listing them (never their values), restoring the
//! previous one, and pruning old previous versions.
#![cfg(feature = "hosted")]

mod hosted_common;

use chrono::{Duration, Utc};
use forge_core::{SecretCtx, SecretRef, SecretResolver as _, TenantId};
use hosted_common::{Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

/// A tenant with project `shop` and secret `key` set to `one`, then `two`.
async fn fixture(h: &Hosted) -> (String, TenantId, Uuid) {
    let slug = format!("s{}", &Uuid::new_v4().simple().to_string()[..10]);
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({ "version": 1, "tools": [] }).to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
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
    for v in ["one", "two"] {
        h.ok(
            Method::PUT,
            &format!("/tenants/{slug}/secrets/key"),
            json!({ "value": v }),
        )
        .await;
    }
    (slug, tid, project)
}

async fn value(h: &Hosted, project: Uuid) -> String {
    h.state
        .secrets
        .resolve(
            &SecretCtx {
                project_id: project,
            },
            &SecretRef::parse("sealed:key").unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn restore_previous_version() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (slug, _, project) = fixture(&h).await;
    assert_eq!(value(&h, project).await, "two");
    let v = h
        .ok(
            Method::GET,
            &format!("/tenants/{slug}/secrets/key/versions"),
            Value::Null,
        )
        .await;
    let list = v.as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(
        (list[0]["version"].clone(), list[0]["status"].clone()),
        (json!(2), json!("active"))
    );
    assert_eq!(
        (list[1]["version"].clone(), list[1]["status"].clone()),
        (json!(1), json!("previous"))
    );
    assert!(list[1]["superseded_at"].is_string(), "{v}");
    assert!(list[1]["restorable_until"].is_string(), "{v}");

    let r = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/secrets/key/restore"),
            Value::Null,
        )
        .await;
    assert_eq!(r["version"], 3, "{r}");
    assert_eq!(value(&h, project).await, "one");
    // Undoable: the value restored over is now the previous one.
    let v = h
        .ok(
            Method::GET,
            &format!("/tenants/{slug}/secrets/key/versions"),
            Value::Null,
        )
        .await;
    let versions: Vec<(i64, String)> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["version"].as_i64().unwrap(),
                x["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(versions, [(3, "active".into()), (2, "previous".into())]);
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/secrets/key/restore"),
        Value::Null,
    )
    .await;
    assert_eq!(value(&h, project).await, "two");

    // Needs secrets:write.
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": "ro", "scopes": ["tenants:read"] }),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{slug}/secrets/key/restore"),
            &tok,
            Value::Null,
        )
        .await;
    assert_eq!(s, 403);
    let _ = BOOT;
}

#[tokio::test]
async fn versions_never_show_values() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (slug, _, _) = fixture(&h).await;
    for path in [
        format!("/tenants/{slug}/secrets/key/versions"),
        format!("/tenants/{slug}/secrets"),
    ] {
        let body = h.ok(Method::GET, &path, Value::Null).await.to_string();
        assert!(
            !body.contains("\"one\"") && !body.contains("\"two\""),
            "{body}"
        );
        assert!(!body.contains("ciphertext"), "{body}");
    }
    let (s, _) = h
        .api(
            Method::GET,
            &format!("/tenants/{slug}/secrets/nope/versions"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn old_previous_pruned() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (slug, tid, project) = fixture(&h).await;
    // The previous version was replaced eight days ago.
    sqlx::query(
        "UPDATE tenant_secrets SET superseded_at = $2 WHERE tenant_id = $1 AND status = 'previous'",
    )
    .bind(tid.0.to_string())
    .bind(Utc::now() - Duration::days(8))
    .execute(forge_store::pg_test::operator_pool(&h.state.store))
    .await
    .unwrap();
    let pruned = h
        .state
        .store
        .operator()
        .prune_superseded_secrets(Utc::now() - Duration::days(7))
        .await
        .unwrap();
    assert!(pruned >= 1);
    let v = h
        .ok(
            Method::GET,
            &format!("/tenants/{slug}/secrets/key/versions"),
            Value::Null,
        )
        .await;
    assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
    let (s, body) = h
        .api(
            Method::POST,
            &format!("/tenants/{slug}/secrets/key/restore"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 409, "{body}");
    assert_eq!(value(&h, project).await, "two");
}
