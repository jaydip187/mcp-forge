//! The operator creates tenants with a first admin (a password account and
//! a one-time invite link), changes their method ceiling and subdomain
//! switch, and issues reset links.
#![cfg(feature = "hosted")]

mod hosted_common;

use forge_core::{MemberRole, TenantId};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn start() -> Option<Hosted> {
    Hosted::start(env!("CARGO_CRATE_NAME"), false).await
}

fn tid(v: &Value) -> TenantId {
    TenantId(v["id"].as_str().unwrap().parse().unwrap())
}

fn fields(v: &Value) -> Vec<String> {
    v["error"]["fields"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| f["field"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The token in a link URL, after checking its shape.
fn token_of(url: &str, origin: &str) -> String {
    let prefix = format!("{origin}/auth/link?token=");
    let token = url
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("{url} should start with {prefix}"));
    assert!(token.starts_with("fl_"), "{token}");
    token.to_owned()
}

async fn audit(h: &Hosted, t: &str) -> Vec<Value> {
    h.ok(Method::GET, &format!("/audit?tenant={t}"), Value::Null)
        .await
        .as_array()
        .unwrap()
        .clone()
}

/// A new tenant whose first admin is `login`: (tenant JSON, admin member id).
async fn with_admin(h: &Hosted, t: &str, login: &str) -> (Value, Uuid) {
    let created = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": t, "name": t, "admin_login": login }),
        )
        .await;
    let members = h
        .ok(Method::GET, &format!("/tenants/{t}/members"), Value::Null)
        .await;
    let id = members[0]["id"].as_str().unwrap().parse().unwrap();
    (created, id)
}

#[tokio::test]
async fn create_with_admin_login_returns_invite_once() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (status, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": t, "name": "Acme", "admin_login": "  ann@x.io " }),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(v["slug"], t);
    assert_eq!(v["subdomain_enabled"], true);
    let token = token_of(
        v["invite"]["url"].as_str().unwrap(),
        &format!("https://{t}.{BASE}"),
    );
    let expires: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(v["invite"]["expires_at"].clone()).unwrap();
    let left = expires - chrono::Utc::now();
    assert!(
        left > chrono::Duration::hours(23) && left <= chrono::Duration::hours(24),
        "{left}"
    );

    // One admin, shown by login, bound to a `local` identity: no email or
    // subject that an OIDC or embed sign-in could claim.
    let members = h
        .ok(Method::GET, &format!("/tenants/{t}/members"), Value::Null)
        .await;
    let list = members.as_array().unwrap();
    assert_eq!(list.len(), 1, "{members}");
    assert_eq!(list[0]["login"], "ann@x.io");
    assert_eq!(list[0]["role"], "admin");
    assert_eq!(list[0]["email"], Value::Null);
    let stored = h.state.store.tenant(tid(&v)).list_members().await.unwrap();
    assert_eq!(stored[0].role, MemberRole::Admin);
    assert_eq!(stored[0].email, None);
    assert_eq!(stored[0].subject, None);
    let identity = h
        .state
        .store
        .operator()
        .get_identity(stored[0].identity_id.expect("bound to an identity"))
        .await
        .unwrap();
    assert_eq!(identity.issuer, "local");
    assert_eq!(identity.subject, format!("{}:{}", tid(&v).0, stored[0].id));
    assert_eq!(identity.email, None);

    // The invite is never shown again.
    for path in [
        format!("/tenants/{t}"),
        format!("/tenants/{t}/members"),
        "/tenants".to_owned(),
    ] {
        let again = h.ok(Method::GET, &path, Value::Null).await;
        assert!(!again.to_string().contains(&token), "{path}: {again}");
    }
    let log = Value::from(audit(&h, &t).await).to_string();
    assert!(log.contains("tenant.admin_invited"), "{log}");
    assert!(!log.contains(&token) && !log.contains("token="), "{log}");

    // With the subdomain off, the link uses the path form.
    let t2 = uniq("t");
    let v2 = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": t2, "name": t2, "admin_login": "root", "subdomain_enabled": false }),
        )
        .await;
    assert_eq!(v2["subdomain_enabled"], false);
    token_of(
        v2["invite"]["url"].as_str().unwrap(),
        &format!("https://{BASE}/t/{t2}"),
    );
}

#[tokio::test]
async fn reserved_slug_is_422_for_new_tenant() {
    let Some(h) = start().await else { return };
    for slug in ["admin", "www", "t", "operator"] {
        let (status, v) = h
            .api(
                Method::POST,
                "/tenants",
                BOOT,
                json!({ "slug": slug, "name": slug }),
            )
            .await;
        assert_eq!(status, 422, "{slug}: {v}");
        assert_eq!(fields(&v), ["slug"], "{slug}: {v}");
    }
}

#[tokio::test]
async fn bad_admin_login_is_422_naming_field() {
    let Some(h) = start().await else { return };
    for login in ["   ".to_owned(), "a\u{7}b".to_owned(), "x".repeat(255)] {
        let t = uniq("t");
        let (status, v) = h
            .api(
                Method::POST,
                "/tenants",
                BOOT,
                json!({ "slug": t, "name": t, "admin_login": login }),
            )
            .await;
        assert_eq!(status, 422, "{login:?}: {v}");
        assert_eq!(fields(&v), ["admin_login"], "{v}");
        // Nothing was created.
        let (status, _) = h
            .api(Method::GET, &format!("/tenants/{t}"), BOOT, Value::Null)
            .await;
        assert_eq!(status, 404);
    }
    // 254 characters, not an address, is fine.
    let t = uniq("t");
    let (status, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": t, "name": t, "admin_login": "y".repeat(254) }),
        )
        .await;
    assert_eq!(status, 201, "{v}");
}

#[tokio::test]
async fn create_without_admin_login_still_works() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (status, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": t, "name": t }),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    assert!(v.get("invite").is_none(), "{v}");
    assert_eq!(v["subdomain_enabled"], true);
    assert_eq!(v["policy"]["inbound"]["api_key"], false);
    assert_eq!(v["policy"]["inbound"]["oauth"], true);
    let members = h
        .ok(Method::GET, &format!("/tenants/{t}/members"), Value::Null)
        .await;
    assert_eq!(members, json!([]));
}

#[tokio::test]
async fn operator_reset_needs_credentials_scope() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, admin) = with_admin(&h, &t, "ann").await;
    let path = format!("/tenants/{t}/members/{admin}/reset-link");

    let wide = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": uniq("wide"), "scopes": ["tenants:write", "members:write", "keys:write"] }),
        )
        .await;
    let (status, v) = h
        .api(
            Method::POST,
            &path,
            wide["token"].as_str().unwrap(),
            Value::Null,
        )
        .await;
    assert_eq!(status, 403, "{v}");

    let creds = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": uniq("creds"), "scopes": ["credentials:write"] }),
        )
        .await;
    let creds = creds["token"].as_str().unwrap().to_owned();
    let (status, v) = h.api(Method::POST, &path, &creds, Value::Null).await;
    assert_eq!(status, 200, "{v}");
    let token = token_of(v["url"].as_str().unwrap(), &format!("https://{t}.{BASE}"));
    let expires: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(v["expires_at"].clone()).unwrap();
    assert!(expires - chrono::Utc::now() <= chrono::Duration::hours(1));
    let log = Value::from(audit(&h, &t).await).to_string();
    assert!(log.contains("member.reset_link_issued"), "{log}");
    assert!(!log.contains(&token), "{log}");

    // A member who signs in elsewhere (no local account) gets no link.
    let other = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/members"),
            json!({ "email": "bob@x.io", "role": "admin" }),
        )
        .await;
    let (status, v) = h
        .api(
            Method::POST,
            &format!(
                "/tenants/{t}/members/{}/reset-link",
                other["id"].as_str().unwrap()
            ),
            &creds,
            Value::Null,
        )
        .await;
    assert_eq!(status, 422, "{v}");
    let (status, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{t}/members/{}/reset-link", Uuid::new_v4()),
            &creds,
            Value::Null,
        )
        .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn operator_reset_is_rate_limited() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, admin) = with_admin(&h, &t, "ann").await;
    let path = format!("/tenants/{t}/members/{admin}/reset-link");
    let mut urls = std::collections::BTreeSet::new();
    for i in 0..10 {
        let (status, v) = h.api(Method::POST, &path, BOOT, Value::Null).await;
        assert_eq!(status, 200, "link {i}: {v}");
        urls.insert(v["url"].as_str().unwrap().to_owned());
    }
    assert_eq!(urls.len(), 10);
    let (status, v) = h.api(Method::POST, &path, BOOT, Value::Null).await;
    assert_eq!(status, 429, "{v}");
    // Another tenant has its own allowance.
    let t2 = uniq("t");
    let (_, admin2) = with_admin(&h, &t2, "ann").await;
    let (status, v) = h
        .api(
            Method::POST,
            &format!("/tenants/{t2}/members/{admin2}/reset-link"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{v}");
}

#[tokio::test]
async fn policy_patch_is_audited() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let v = h
        .ok(
            Method::PATCH,
            &format!("/tenants/{t}"),
            json!({ "policy": { "inbound": { "api_key": true, "key_max_days": 30 } },
                    "subdomain_enabled": false }),
        )
        .await;
    assert_eq!(v["policy"]["inbound"]["api_key"], true);
    assert_eq!(
        v["policy"]["inbound"]["oauth"], true,
        "merge keeps the rest"
    );
    assert_eq!(v["policy"]["inbound"]["key_max_days"], 30);
    assert_eq!(v["subdomain_enabled"], false);
    let (status, v) = h
        .api(
            Method::PATCH,
            &format!("/tenants/{t}"),
            BOOT,
            json!({ "subdomain_enabled": "no" }),
        )
        .await;
    assert!(status == 400 || status == 422, "{status} {v}");

    let log = audit(&h, &t).await;
    let entry = log
        .iter()
        .find(|e| e["action"] == "tenant.changed")
        .unwrap_or_else(|| panic!("{log:?}"));
    let d = &entry["details"];
    assert_eq!(d["before"]["policy"]["inbound"]["api_key"], false, "{d}");
    assert_eq!(d["after"]["policy"]["inbound"]["api_key"], true, "{d}");
    assert_eq!(d["before"]["subdomain_enabled"], true, "{d}");
    assert_eq!(d["after"]["subdomain_enabled"], false, "{d}");
    assert_eq!(entry["actor"], "operator:bootstrap");

    // A reset link for a tenant with the subdomain off uses the path form.
    let t2 = uniq("t");
    let (_, admin) = with_admin(&h, &t2, "root").await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t2}"),
        json!({ "subdomain_enabled": false }),
    )
    .await;
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{t2}/members/{admin}/reset-link"),
            Value::Null,
        )
        .await;
    token_of(
        v["url"].as_str().unwrap(),
        &format!("https://{BASE}/t/{t2}"),
    );
}

/// Makes inserting the password account for login `boom-admin` fail in
/// this binary's database (a fault for the first-admin step).
async fn fail_login_boom() {
    use sqlx::{ConnectOptions, Connection};
    let url = std::env::var(forge_store::pg_test::ADMIN_URL_VAR).unwrap();
    let opts: sqlx::postgres::PgConnectOptions = url.parse().unwrap();
    let mut c = opts
        .database(&format!("mcp_forge_test_{}", env!("CARGO_CRATE_NAME")))
        .connect()
        .await
        .unwrap();
    for sql in [
        "CREATE OR REPLACE FUNCTION test_fail_boom() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected failure'; END $$",
        "DROP TRIGGER IF EXISTS test_fail_boom ON local_accounts",
        "CREATE TRIGGER test_fail_boom BEFORE INSERT ON local_accounts FOR EACH ROW \
         WHEN (NEW.login = 'boom-admin') EXECUTE FUNCTION test_fail_boom()",
    ] {
        sqlx::query(sql).execute(&mut c).await.unwrap();
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn failed_admin_step_leaves_slug_free() {
    let Some(h) = start().await else { return };
    fail_login_boom().await;
    let t = uniq("t");
    let (status, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": t, "name": t, "admin_login": "boom-admin" }),
        )
        .await;
    assert_eq!(status, 500, "{v}");
    // Nothing was left behind: no tenant, no `local` identity.
    let (status, _) = h
        .api(Method::GET, &format!("/tenants/{t}"), BOOT, Value::Null)
        .await;
    assert_eq!(status, 404);
    let (left,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM identities i WHERE i.issuer = 'local' \
         AND NOT EXISTS (SELECT 1 FROM tenant_members m WHERE m.identity_id = i.id)",
    )
    .fetch_one(forge_store::pg_test::operator_pool(&h.state.store))
    .await
    .unwrap();
    assert_eq!(left, 0, "orphan local identities");
    // The same slug works on a retry.
    let (status, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": t, "name": t, "admin_login": "ann" }),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    assert!(v["invite"]["url"].is_string(), "{v}");
}
