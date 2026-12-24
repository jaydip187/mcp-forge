//! `/operator/v1` for members, grants, embed sessions and the admin audit log.

mod hosted_common;

use chrono::Duration;
use forge_core::TenantId;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

/// A tenant with one project `crm`; returns (slug, id).
async fn tenant(h: &Hosted) -> (String, TenantId) {
    let slug = uniq("t");
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
        json!({ "slug": "crm", "name": "CRM", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    (slug, TenantId(t["id"].as_str().unwrap().parse().unwrap()))
}

#[tokio::test]
async fn members_crud_and_validation() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (t, _) = tenant(&h).await;
    let path = format!("/tenants/{t}/members");
    let m = h
        .ok(
            Method::POST,
            &path,
            json!({ "email": "alice@acme.test", "role": "admin" }),
        )
        .await;
    assert_eq!(m["role"], "admin");
    assert_eq!(m["email"], "alice@acme.test");
    let (s, _) = h
        .api(
            Method::POST,
            &path,
            hosted_common::BOOT,
            json!({ "role": "member" }),
        )
        .await;
    assert_eq!(s, 422);
    let (s, _) = h
        .api(
            Method::POST,
            &path,
            hosted_common::BOOT,
            json!({ "email": "b@x.test", "role": "owner" }),
        )
        .await;
    assert_eq!(s, 422);
    let (s, _) = h
        .api(
            Method::POST,
            &path,
            hosted_common::BOOT,
            json!({ "email": "ALICE@acme.test", "role": "member" }),
        )
        .await;
    assert_eq!(s, 409);
    let (s, _) = h
        .api(
            Method::POST,
            &path,
            hosted_common::BOOT,
            json!({ "subject": "s1", "email": "s1@acme.test", "role": "member", "projects": ["nope"] }),
        )
        .await;
    assert_eq!(s, 422);
    let bob = h
        .ok(
            Method::POST,
            &path,
            json!({ "subject": "bob-sub", "email": "bob@acme.test", "role": "member", "projects": ["crm"] }),
        )
        .await;
    assert_eq!(bob["projects"], json!(["crm"]));

    let id = m["id"].as_str().unwrap();
    let p = h
        .ok(
            Method::PATCH,
            &format!("{path}/{id}"),
            json!({ "role": "member", "projects": ["crm"] }),
        )
        .await;
    assert_eq!(
        (p["role"].clone(), p["projects"].clone()),
        (json!("member"), json!(["crm"]))
    );
    let p = h
        .ok(
            Method::PATCH,
            &format!("{path}/{id}"),
            json!({ "projects": null }),
        )
        .await;
    assert_eq!(p["projects"], Value::Null);
    assert_eq!(
        h.ok(Method::GET, &path, Value::Null)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    h.ok(Method::DELETE, &format!("{path}/{id}"), Value::Null)
        .await;
    let (s, _) = h
        .api(
            Method::DELETE,
            &format!("{path}/{id}"),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn removing_member_revokes_grants() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (t, tid) = tenant(&h).await;
    let m = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/members"),
            json!({ "email": "carol@acme.test", "role": "member" }),
        )
        .await;
    let store = h.state.store.clone();
    let ts = store.tenant(tid);
    let who = store
        .operator()
        .upsert_identity(
            "https://idp.test",
            &uniq("s"),
            Some("carol@acme.test"),
            None,
        )
        .await
        .unwrap();
    ts.member_for_identity(&who, Some("https://idp.test"), who.email.as_deref())
        .await
        .unwrap()
        .unwrap();
    let project = ts.get_project_by_slug("crm").await.unwrap().id;
    let (client, _) = ts
        .register_oauth_client("Claude", &["https://claude.ai/cb".into()], "none")
        .await
        .unwrap();
    let g = ts
        .create_oauth_grant(
            &client.client_id,
            project,
            None,
            Some(who.id),
            Duration::hours(1),
            Duration::days(1),
        )
        .await
        .unwrap();
    let grants = h
        .ok(Method::GET, &format!("/tenants/{t}/grants"), Value::Null)
        .await;
    assert_eq!(grants[0]["subject_email"], "carol@acme.test");
    assert_eq!(grants[0]["project"], "crm");
    assert_eq!(grants[0]["client_name"], "Claude");

    h.ok(
        Method::DELETE,
        &format!("/tenants/{t}/members/{}", m["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert!(ts
        .find_oauth_access(&g.access_token)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        h.ok(Method::GET, &format!("/tenants/{t}/grants"), Value::Null)
            .await,
        json!([])
    );

    // Revoking one grant through the API.
    let g2 = ts
        .create_oauth_grant(
            &client.client_id,
            project,
            None,
            None,
            Duration::hours(1),
            Duration::days(1),
        )
        .await
        .unwrap();
    h.ok(
        Method::DELETE,
        &format!("/tenants/{t}/grants/{}", g2.grant.id),
        Value::Null,
    )
    .await;
    assert!(ts
        .find_oauth_access(&g2.access_token)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn embed_session_url_is_one_time_shape() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (t, _) = tenant(&h).await;
    let path = format!("/tenants/{t}/embed-sessions");
    let r = h
        .ok(
            Method::POST,
            &path,
            json!({ "subject": "u-1", "email": "dan@acme.test", "role": "member" }),
        )
        .await;
    let url = url::Url::parse(r["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some(BASE));
    assert_eq!(url.path(), format!("/t/{t}/auth/embed"));
    assert!(url.query_pairs().any(|(k, v)| k == "token" && v.len() > 20));
    assert!(r["expires_at"].is_string());
    for bad in [
        json!({ "subject": "u-1", "ttl_secs": 900 }),
        json!({ "subject": "u-1", "return_to": "https://evil.com" }),
        json!({ "subject": "u-1", "return_to": "//evil.com/x" }),
        json!({ "subject": "" }),
        json!({ "subject": "u-1", "role": "owner" }),
    ] {
        let (s, v) = h
            .api(Method::POST, &path, hosted_common::BOOT, bad.clone())
            .await;
        assert_eq!(s, 422, "{bad}: {v}");
    }
    h.ok(
        Method::POST,
        &path,
        json!({ "subject": "u-1", "return_to": "/oauth/authorize?x=1" }),
    )
    .await;
}

#[tokio::test]
async fn every_change_is_audited() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (t, tid) = tenant(&h).await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/api"),
        json!({ "value": "s3cr3t-value-xyz" }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": "eve@acme.test", "role": "admin" }),
    )
    .await;
    h.ok(Method::GET, &format!("/tenants/{t}/members"), Value::Null)
        .await;
    // A refused change isn't recorded.
    h.api(
        Method::POST,
        &format!("/tenants/{t}/members"),
        hosted_common::BOOT,
        json!({ "role": "x" }),
    )
    .await;

    let log = h
        .ok(
            Method::GET,
            &format!("/audit?tenant={t}&limit=50"),
            Value::Null,
        )
        .await;
    let rows = log.as_array().unwrap();
    let actions: Vec<_> = rows.iter().map(|r| r["action"].as_str().unwrap()).collect();
    assert_eq!(
        actions,
        [
            "POST /tenants/{tenant}/members",
            "PUT /tenants/{tenant}/secrets/{name}",
            "POST /tenants/{tenant}/projects",
            "POST /tenants",
        ],
        "{log}"
    );
    assert!(rows.iter().all(|r| r["actor"] == "operator:bootstrap"));
    assert!(rows.iter().all(|r| r["tenant_id"] == json!(tid.0)));
    assert_eq!(rows[1]["target"], format!("/tenants/{t}/secrets/api"));
    assert!(!log.to_string().contains("s3cr3t"));
    // Tenant creation is in the deployment-wide log.
    let all = h.ok(Method::GET, "/audit?limit=500", Value::Null).await;
    assert!(all
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["action"] == "POST /tenants" && r["tenant_id"] == json!(tid.0)));
}

#[tokio::test]
async fn scopes_enforced() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (t, _) = tenant(&h).await;
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": uniq("w"), "scopes": ["tenants:write", "tenants:read"] }),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{t}/members"),
            &tok,
            json!({ "email": "x@y.test", "role": "member" }),
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = h.api(Method::GET, "/audit", &tok, Value::Null).await;
    assert_eq!(s, 403);
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            &tok,
            json!({ "subject": "u" }),
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = h
        .api(
            Method::GET,
            &format!("/tenants/{t}/members"),
            &tok,
            Value::Null,
        )
        .await;
    assert_eq!(s, 200);
    let (s, _) = h
        .api(
            Method::GET,
            &format!("/tenants/{t}/grants"),
            &tok,
            Value::Null,
        )
        .await;
    assert_eq!(s, 200);
}
