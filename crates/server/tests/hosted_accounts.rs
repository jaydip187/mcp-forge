//! The operator creates tenants with a first admin (a password account and
//! a one-time invite link), changes their method ceiling and subdomain
//! switch, and issues reset links. Admins set their password from a link
//! and sign in with it.

mod hosted_common;

use forge_core::{MemberRole, TenantId};
use hosted_common::browser::{Browser, Page};
use hosted_common::mock_idp::MockIdp;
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

/// `login` as saved in tenant `t`.
fn full(login: &str, t: &str) -> String {
    format!("{login}-{t}")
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
    assert_eq!(list[0]["login"], full("ann@x.io", &t));
    assert_eq!(v["invite"]["login"], full("ann@x.io", &t));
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
    // 254 characters with the tenant, not an address, is fine.
    let t = uniq("t");
    let (status, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": t, "name": t, "admin_login": "y".repeat(253 - t.len()) }),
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
         WHEN (NEW.login LIKE 'boom-admin-%') EXECUTE FUNCTION test_fail_boom()",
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

// ---- password sign-in (Task 8) ------------------------------------------------

fn enc(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter())
        .finish()
}

const PW: &str = "correct horse battery staple";
const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

fn site(t: &str) -> String {
    format!("https://{t}.{BASE}")
}

/// A new tenant `t` whose first admin is `login`: (admin member id, invite token).
async fn invited(h: &Hosted, t: &str, login: &str) -> (Uuid, String) {
    let (created, id) = with_admin(h, t, login).await;
    let token = token_of(created["invite"]["url"].as_str().unwrap(), &site(t));
    (id, token)
}

/// Uses a link on `origin` the way its page's form does.
async fn set_password(b: &Browser, origin: &str, token: &str, pw: &str) -> Page {
    b.send(
        Method::POST,
        &format!("{origin}/auth/link"),
        Some(&[("token", token), ("password", pw)]),
    )
    .await
}

/// Signs in on `origin` the way the sign-in page's form does.
async fn sign_in(b: &Browser, origin: &str, login: &str, pw: &str) -> Page {
    b.send(
        Method::POST,
        &format!("{origin}/auth/password"),
        Some(&[("login", login), ("password", pw)]),
    )
    .await
}

/// The same sign-in as a JSON API call: status and body.
async fn sign_in_json(h: &Hosted, t: &str, login: &str, pw: &str) -> (u16, Value) {
    let host = format!("{t}.{BASE}");
    let r = h
        .http(&host)
        .post(h.url(&host, "/auth/password"))
        .json(&json!({ "login": login, "password": pw }))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

async fn session(b: &Browser, origin: &str) -> (u16, Value) {
    b.api(
        Method::GET,
        &format!("{origin}/portal/api/session"),
        None,
        None,
    )
    .await
}

/// A tenant `t` whose admin `ann` has set password [`PW`], and a browser
/// signed in as her: (browser, admin member id).
async fn signed_admin(h: &Hosted, t: &str) -> (Browser, Uuid) {
    let (id, token) = invited(h, t, "ann").await;
    let b = Browser::new(h, &[t]);
    let r = set_password(&b, &site(t), &token, PW).await;
    assert_eq!(r.status, 303, "{}", r.body);
    (b, id)
}

/// The value of hidden input `name` in a page's form (HTML-unescaped).
fn hidden(page: &Page, name: &str) -> String {
    let pat = format!("name=\"{name}\" value=\"");
    let i = page
        .body
        .find(&pat)
        .unwrap_or_else(|| panic!("no {name} in {}", page.body))
        + pat.len();
    page.body[i..i + page.body[i..].find('"').unwrap()]
        .replace("&amp;", "&")
        .replace("&#x2F;", "/")
        .replace("&#47;", "/")
}

#[tokio::test]
async fn invite_link_sets_password_and_signs_in() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann@x.io").await;
    let b = Browser::new(&h, &[&t]);
    let page = b
        .get(&format!("{}/auth/link?token={token}", site(&t)))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("name=\"password\""), "{}", page.body);
    assert!(page.body.contains("ann@x.io"), "{}", page.body);
    assert_eq!(page.headers["referrer-policy"], "no-referrer");
    assert_eq!(page.headers["cache-control"], "no-store");

    let r = set_password(&b, &site(&t), &hidden(&page, "token"), PW).await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(
        r.location.as_deref(),
        Some(format!("{}/", site(&t)).as_str())
    );
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    let (s, v) = session(&b, &site(&t)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["role"], "admin");

    // The password now signs in from another browser.
    let other = Browser::new(&h, &[&t]);
    let r = sign_in(
        &other,
        &site(&t),
        &format!("  {} ", full("ANN@x.io", &t)),
        PW,
    )
    .await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(session(&other, &site(&t)).await.0, 200);

    // A tenant with the subdomain off does the same under /t/{slug}.
    let t2 = uniq("t");
    let v2 = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": t2, "name": t2, "admin_login": "root", "subdomain_enabled": false }),
        )
        .await;
    let origin = format!("https://{BASE}/t/{t2}");
    let token = token_of(v2["invite"]["url"].as_str().unwrap(), &origin);
    let b = Browser::new(&h, &[]);
    let r = set_password(&b, &origin, &token, PW).await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(r.location.as_deref(), Some(format!("{origin}/").as_str()));
    assert_eq!(session(&b, &origin).await.0, 200);
    let fresh = Browser::new(&h, &[]);
    assert_eq!(
        sign_in(&fresh, &origin, &full("root", &t2), PW)
            .await
            .status,
        303
    );
    assert_eq!(session(&fresh, &origin).await.0, 200);
}

#[tokio::test]
async fn link_second_use_refused() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann").await;
    let b = Browser::new(&h, &[&t]);
    assert_eq!(set_password(&b, &site(&t), &token, PW).await.status, 303);
    let again = Browser::new(&h, &[&t]);
    let r = set_password(&again, &site(&t), &token, "another long passphrase").await;
    assert_eq!(r.status, 410, "{}", r.body);
    assert!(r.body.contains("no longer"), "{}", r.body);
    assert!(again
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_none());
    let page = again
        .get(&format!("{}/auth/link?token={token}", site(&t)))
        .await;
    assert_eq!(page.status, 410, "{}", page.body);
    let page = again
        .get(&format!("{}/auth/link?token=fl_nonsense", site(&t)))
        .await;
    assert_eq!(page.status, 410, "{}", page.body);
    // The first password still stands.
    assert_eq!(
        sign_in(&again, &site(&t), &full("ann", &t), PW)
            .await
            .status,
        303
    );
    assert_eq!(
        sign_in(
            &Browser::new(&h, &[&t]),
            &site(&t),
            &full("ann", &t),
            "another long passphrase"
        )
        .await
        .status,
        401
    );
}

#[tokio::test]
async fn weak_password_is_422() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "administrator1").await;
    let b = Browser::new(&h, &[&t]);
    // The username, with or without the tenant.
    let whole = full("administrator1", &t);
    for pw in ["too short", "administrator1", "ADMINISTRATOR1", &whole] {
        let r = set_password(&b, &site(&t), &token, pw).await;
        assert_eq!(r.status, 422, "{pw}: {}", r.body);
        assert!(r.body.contains("name=\"password\""), "{}", r.body);
    }
    // The API form names the field.
    let host = format!("{t}.{BASE}");
    let r = h
        .http(&host)
        .post(h.url(&host, "/auth/link"))
        .json(&json!({ "token": token, "password": "short" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 422);
    assert_eq!(fields(&r.json().await.unwrap()), ["password"]);
    // A refused password didn't use the link up.
    assert_eq!(set_password(&b, &site(&t), &token, PW).await.status, 303);
}

#[tokio::test]
async fn unknown_login_and_wrong_password_identical() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    signed_admin(&h, &t).await;
    let b = Browser::new(&h, &[&t]);
    let unknown = sign_in(&b, &site(&t), &full("nobody", &t), PW).await;
    let wrong = sign_in(&b, &site(&t), &full("ann", &t), "not the password at all").await;
    assert_eq!(unknown.status, 401, "{}", unknown.body);
    assert_eq!(wrong.status, 401, "{}", wrong.body);
    // Alike but for the username, which stays filled in.
    assert_eq!(
        unknown.body.replace(&full("nobody", &t), "NAME"),
        wrong.body.replace(&full("ann", &t), "NAME")
    );
    assert!(b
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_none());

    let failed = json!({ "error": "sign_in_failed" });
    assert_eq!(
        sign_in_json(&h, &t, &full("nobody", &t), PW).await,
        (401, failed.clone())
    );
    assert_eq!(
        sign_in_json(&h, &t, &full("ann", &t), "not the password at all").await,
        (401, failed.clone())
    );
    // An admin who hasn't set a password yet, and a key user, get the same.
    let tid = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    h.state
        .store
        .tenant(tid)
        .add_user(
            &forge_store::NewTenantUser {
                login: "bob@x.io".into(),
                display_name: "Bob".into(),
                projects: None,
            },
            "test",
        )
        .await
        .unwrap();
    assert_eq!(
        sign_in_json(&h, &t, &full("bob@x.io", &t), PW).await,
        (401, failed.clone())
    );
    let t2 = uniq("t");
    invited(&h, &t2, "ann").await;
    assert_eq!(sign_in_json(&h, &t2, "ann", PW).await, (401, failed));
    // A form posted from another site is refused before anything is checked.
    let host = format!("{t}.{BASE}");
    let r = h
        .http(&host)
        .post(h.url(&host, "/auth/password"))
        .header("origin", "https://evil.example")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(enc(&[("login", &full("ann", &t)), ("password", PW)]))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403);
    let r = h
        .http(&host)
        .post(h.url(&host, "/auth/password"))
        .header("origin", site(&t))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(enc(&[("login", &full("ann", &t)), ("password", PW)]))
        .send()
        .await
        .unwrap();
    // (reqwest followed the 303 into the portal.)
    assert_eq!(r.status().as_u16(), 200);
}

#[tokio::test]
async fn lockout_after_five_failures() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    signed_admin(&h, &t).await;
    let b = Browser::new(&h, &[&t]);
    let failed = sign_in(&b, &site(&t), &full("nobody", &t), PW).await.body;
    for i in 0..5 {
        let r = sign_in(&b, &site(&t), &full("ann", &t), "wrong password here").await;
        assert_eq!(r.status, 401, "{i}");
    }
    // Locked: the right password is refused, the same way.
    let r = sign_in(&b, &site(&t), &full("ann", &t), PW).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(
        r.body.replace(&full("ann", &t), "NAME"),
        failed.replace(&full("nobody", &t), "NAME")
    );
    assert!(b
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_none());
    let tid = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    let (acct, _) = h
        .state
        .store
        .tenant(tid)
        .account_for_login(&full("ann", &t))
        .await
        .unwrap()
        .unwrap();
    let until = acct.locked_until.expect("locked");
    assert!(until > chrono::Utc::now() + chrono::Duration::minutes(14));
    assert!(until <= chrono::Utc::now() + chrono::Duration::minutes(15));
    // Ten attempts a minute from one address (and for one login), then 429.
    for _ in 0..3 {
        assert_eq!(
            sign_in(&b, &site(&t), &full("ann", &t), PW).await.status,
            401
        );
    }
    let r = sign_in(&b, &site(&t), &full("ann", &t), PW).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    assert_eq!(
        sign_in_json(&h, &t, &full("someone-else", &t), PW).await.0,
        429
    );
}

#[tokio::test]
async fn portal_cookie_does_not_authenticate_mcp() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, _) = signed_admin(&h, &t).await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "crm", "name": "crm", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    let host = format!("{t}.{BASE}");
    let cookie = b.cookie(&host, "__Host-forge_session").expect("signed in");
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "t", "version": "1" } } });
    let send = |req: reqwest::RequestBuilder| {
        let init = init.clone();
        async move {
            req.header("accept", "application/json, text/event-stream")
                .json(&init)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    let url = h.url(&host, "/mcp/crm");
    let http = h.http(&host);
    assert_eq!(
        send(
            http.post(&url)
                .header("cookie", format!("__Host-forge_session={cookie}"))
        )
        .await,
        401
    );
    assert_eq!(send(http.post(&url).bearer_auth(&cookie)).await, 401);
    assert_eq!(send(http.post(&url)).await, 401);
}

#[tokio::test]
async fn session_of_one_tenant_unknown_at_another() {
    let Some(h) = start().await else { return };
    let (a, other) = (uniq("a"), uniq("b"));
    let (b, _) = signed_admin(&h, &a).await;
    signed_admin(&h, &other).await;
    let cookie = b
        .cookie(&format!("{a}.{BASE}"), "__Host-forge_session")
        .expect("signed in");
    assert_eq!(session(&b, &site(&a)).await.0, 200);
    let thief = Browser::new(&h, &[&other]);
    thief.plant(
        &format!("{other}.{BASE}"),
        "/",
        "__Host-forge_session",
        &cookie,
    );
    assert_eq!(session(&thief, &site(&other)).await.0, 401);
    thief.plant(BASE, &format!("/t/{other}"), "forge_session", &cookie);
    assert_eq!(
        session(&thief, &format!("https://{BASE}/t/{other}"))
            .await
            .0,
        401
    );
    // The same login at the other tenant is a different account.
    assert_eq!(
        sign_in_json(&h, &other, "ann", "not ann's password!")
            .await
            .0,
        401
    );
}

#[tokio::test]
async fn oidc_email_equal_to_user_login_does_not_sign_in() {
    let idp = MockIdp::start().await;
    let Some(h) = Hosted::start_oidc(env!("CARGO_CRATE_NAME"), &idp).await else {
        return;
    };
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let tid = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    h.state
        .store
        .tenant(tid)
        .add_user(
            &forge_store::NewTenantUser {
                login: "ann@x.io".into(),
                display_name: "Ann".into(),
                projects: None,
            },
            "test",
        )
        .await
        .unwrap();

    // With a provider, the sign-in page offers both.
    let b = Browser::new(&h, &[&t]);
    let page = b
        .get(&format!("{}/auth/login?here=1&next=/auth/me", site(&t)))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("action=\"/auth/password\""),
        "{}",
        page.body
    );
    assert!(page.body.contains("via=oidc"), "{}", page.body);

    // The provider vouches for ann@x.io: no session for anyone.
    idp.sign_in_as(&uniq("sub"), Some("ann@x.io"), true);
    let page = b
        .follow(&format!("{}/auth/login?via=oidc&next=/auth/me", site(&t)))
        .await;
    assert_eq!(page.status, 403, "{}", page.body);
    assert!(b
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_none());
    assert_eq!(session(&b, &site(&t)).await.0, 401);
    // Nor does the password form know the user.
    assert_eq!(sign_in(&b, &site(&t), "ann@x.io", PW).await.status, 401);
    assert!(h
        .state
        .store
        .tenant(tid)
        .list_members()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn reset_notice_shown_once() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (old, admin) = signed_admin(&h, &t).await;
    let (_, v) = session(&old, &site(&t)).await;
    assert!(v.get("notice").is_none_or(Value::is_null), "{v}");

    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/members/{admin}/reset-link"),
            Value::Null,
        )
        .await;
    let token = token_of(link["url"].as_str().unwrap(), &site(&t));
    let b = Browser::new(&h, &[&t]);
    let new_pw = "a brand new long passphrase";
    assert_eq!(
        set_password(&b, &site(&t), &token, new_pw).await.status,
        303
    );
    // The reset ended the earlier session.
    assert_eq!(session(&old, &site(&t)).await.0, 401);

    // The session the link started doesn't use the notice up: it is for
    // whoever signs in next with the password.
    let (s, v) = session(&b, &site(&t)).await;
    assert_eq!(s, 200, "{v}");
    assert!(v.get("notice").is_none_or(Value::is_null), "{v}");

    let b = Browser::new(&h, &[&t]);
    assert!(
        sign_in(&b, &site(&t), &full("ann", &t), new_pw)
            .await
            .status
            < 400
    );
    let (s, v) = session(&b, &site(&t)).await;
    assert_eq!(s, 200, "{v}");
    assert!(
        v["notice"]["reset_by"]
            .as_str()
            .is_some_and(|by| by.starts_with("operator")),
        "{v}"
    );
    let at: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(v["notice"]["reset_at"].clone()).unwrap();
    assert!(chrono::Utc::now() - at < chrono::Duration::minutes(1));
    let (_, again) = session(&b, &site(&t)).await;
    assert!(again.get("notice").is_none_or(Value::is_null), "{again}");
    // The old password is gone.
    assert_eq!(sign_in_json(&h, &t, &full("ann", &t), PW).await.0, 401);
    assert_eq!(sign_in_json(&h, &t, &full("ann", &t), new_pw).await.0, 200);
}

#[tokio::test]
async fn sign_out_everywhere_ends_all_sessions() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (one, _) = signed_admin(&h, &t).await;
    let two = Browser::new(&h, &[&t]);
    assert_eq!(
        sign_in(&two, &site(&t), &full("ann", &t), PW).await.status,
        303
    );
    let url = format!("{}/auth/sign-out-everywhere", site(&t));

    let (s, _) = one.api(Method::POST, &url, None, None).await;
    assert_eq!(s, 403, "needs the CSRF token");
    assert_eq!(session(&two, &site(&t)).await.0, 200);
    let (s, _) = Browser::new(&h, &[&t])
        .api(Method::POST, &url, None, Some("x"))
        .await;
    assert_eq!(s, 401, "needs a session");

    let (_, v) = session(&one, &site(&t)).await;
    let csrf = v["csrf"].as_str().unwrap().to_owned();
    let (s, v) = one.api(Method::POST, &url, None, Some(&csrf)).await;
    assert!((200..300).contains(&s), "{s} {v}");
    assert_eq!(session(&one, &site(&t)).await.0, 401);
    assert_eq!(session(&two, &site(&t)).await.0, 401);
}

#[tokio::test]
async fn oauth_consent_accepts_password_sign_in() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann").await;
    assert_eq!(
        set_password(&Browser::new(&h, &[&t]), &site(&t), &token, PW)
            .await
            .status,
        303
    );
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "crm", "name": "crm", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    let host = format!("{t}.{BASE}");
    let reg: Value = h
        .http(&host)
        .post(h.url(&host, "/oauth/register"))
        .json(
            &json!({ "client_name": "Claude", "redirect_uris": [REDIRECT],
                       "token_endpoint_auth_method": "none" }),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let client = reg["client_id"].as_str().unwrap().to_owned();
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let mut u = url::Url::parse(&format!("{}/oauth/authorize", site(&t))).unwrap();
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client)
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("state", "st-1")
        .append_pair(
            "code_challenge",
            &forge_exec_http::oauth::pkce_challenge(&verifier),
        )
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &format!("{}/mcp/crm", site(&t)));

    // Not signed in: authorize sends the browser to the shared sign-in
    // page. (The tenant's own form still takes the same `next`.)
    let b = Browser::new(&h, &[&t]);
    let login = b.follow(u.as_str()).await;
    assert_eq!(login.status, 200, "{}", login.body);
    assert_eq!(login.url.path(), "/login");
    let next = hidden(&login, "next");
    assert!(next.starts_with("/oauth/consent/"), "{next}");
    let r = b
        .send(
            Method::POST,
            &format!("{}/auth/password", site(&t)),
            Some(&[
                ("login", &full("ann", &t)),
                ("password", PW),
                ("next", &next),
            ]),
        )
        .await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(
        r.location.as_deref(),
        Some(format!("{}{next}", site(&t)).as_str())
    );
    let consent = b.get(r.location.as_deref().unwrap()).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    let csrf = hidden(&consent, "csrf");
    let done = b
        .send(
            Method::POST,
            consent.url.as_str(),
            Some(&[("csrf", &csrf), ("decision", "approve")]),
        )
        .await;
    assert_eq!(done.status, 303, "{}", done.body);
    let back = url::Url::parse(done.location.as_deref().unwrap()).unwrap();
    let q: std::collections::HashMap<String, String> = back.query_pairs().into_owned().collect();
    assert_eq!(q["state"], "st-1");
    let tok: Value = h
        .http(&host)
        .post(h.url(&host, "/oauth/token"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(enc(&[
            ("grant_type", "authorization_code"),
            ("code", q["code"].as_str()),
            ("redirect_uri", REDIRECT),
            ("client_id", &client),
            ("code_verifier", &verifier),
        ]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tok["access_token"].is_string(), "{tok}");

    // A `next` off the site is ignored.
    let c = Browser::new(&h, &[&t]);
    let r = c
        .send(
            Method::POST,
            &format!("{}/auth/password", site(&t)),
            Some(&[
                ("login", &full("ann", &t)),
                ("password", PW),
                ("next", "//evil.example/x"),
            ]),
        )
        .await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(
        r.location.as_deref(),
        Some(format!("{}/", site(&t)).as_str())
    );
}

// ---- portal: admins and users ------------------------------------------------

/// The portal API URL for `path` on tenant `t`'s site.
fn papi(t: &str, path: &str) -> String {
    format!("{}/portal/api{path}", site(t))
}

/// The session's CSRF token.
async fn csrf(b: &Browser, t: &str) -> String {
    let (s, v) = session(b, &site(t)).await;
    assert_eq!(s, 200, "{v}");
    v["csrf"].as_str().unwrap().to_owned()
}

/// A browser signed in to `t` by an embed link as a new person with
/// `role`: (browser, CSRF token).
async fn embedded(h: &Hosted, t: &str, role: &str) -> (Browser, String) {
    let subject = uniq("sub");
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": subject, "email": format!("{subject}@acme.test"), "role": role }),
        )
        .await;
    let b = Browser::new(h, &[t]);
    let landed = b.follow(link["url"].as_str().unwrap()).await;
    assert!(landed.status < 400, "{}", landed.body);
    let c = csrf(&b, t).await;
    (b, c)
}

#[tokio::test]
async fn admin_invites_admin() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, _) = signed_admin(&h, &t).await;
    let c = csrf(&b, &t).await;
    let url = papi(&t, "/members/invite-admin");
    // CSRF first.
    let (s, _) = b
        .api(Method::POST, &url, Some(json!({ "login": "bob" })), None)
        .await;
    assert_eq!(s, 403);
    let (s, v) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "login": "  bob@x.io " })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let token = token_of(v["url"].as_str().unwrap(), &site(&t));
    let expires: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(v["expires_at"].clone()).unwrap();
    let left = expires - chrono::Utc::now();
    assert!(
        left > chrono::Duration::hours(23) && left <= chrono::Duration::hours(24),
        "{left}"
    );
    // Listed as an admin by login; the link is never shown again.
    let (s, members) = b.api(Method::GET, &papi(&t, "/members"), None, None).await;
    assert_eq!(s, 200, "{members}");
    assert!(!members.to_string().contains(&token), "{members}");
    let bob = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["login"] == full("bob@x.io", &t))
        .unwrap_or_else(|| panic!("{members}"))
        .clone();
    assert_eq!(bob["role"], "admin");
    let log = Value::from(audit(&h, &t).await).to_string();
    assert!(log.contains("member.admin_invited"), "{log}");
    assert!(!log.contains(&token) && !log.contains("token="), "{log}");

    // Bob sets his password from the link and is an admin.
    let bb = Browser::new(&h, &[&t]);
    assert_eq!(set_password(&bb, &site(&t), &token, PW).await.status, 303);
    let (s, v) = session(&bb, &site(&t)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["role"], "admin");

    // Logins are shared with users and members, ignoring case.
    for taken in ["ANN", "Bob@X.io"] {
        let (s, v) = b
            .api(
                Method::POST,
                &url,
                Some(json!({ "login": taken })),
                Some(&c),
            )
            .await;
        assert_eq!(s, 409, "{taken}: {v}");
    }
    h.state
        .store
        .tenant(
            h.state
                .store
                .operator()
                .tenant_by_slug(&t)
                .await
                .unwrap()
                .id,
        )
        .add_user(
            &forge_store::NewTenantUser {
                login: full("dana", &t),
                display_name: "Dana".into(),
                projects: None,
            },
            "test",
        )
        .await
        .unwrap();
    let (s, v) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "login": "Dana" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 409, "{v}");
    let (s, v) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "login": "a\u{7}b" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(fields(&v), ["login"], "{v}");
}

#[tokio::test]
async fn admin_resets_other_admin_not_self() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, ann) = signed_admin(&h, &t).await;
    let c = csrf(&b, &t).await;
    let (s, v) = b
        .api(
            Method::POST,
            &papi(&t, "/members/invite-admin"),
            Some(json!({ "login": "bob" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let invite = token_of(v["url"].as_str().unwrap(), &site(&t));
    let (_, members) = b.api(Method::GET, &papi(&t, "/members"), None, None).await;
    let bob = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["login"] == full("bob", &t))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Never for oneself.
    let (s, v) = b
        .api(
            Method::POST,
            &papi(&t, &format!("/members/{ann}/reset-link")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(fields(&v), ["member"], "{v}");

    // For another admin: a 1 h link that replaces the open invite.
    let (s, v) = b
        .api(
            Method::POST,
            &papi(&t, &format!("/members/{bob}/reset-link")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let token = token_of(v["url"].as_str().unwrap(), &site(&t));
    let expires: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(v["expires_at"].clone()).unwrap();
    let left = expires - chrono::Utc::now();
    assert!(
        left > chrono::Duration::minutes(59) && left <= chrono::Duration::hours(1),
        "{left}"
    );
    let bb = Browser::new(&h, &[&t]);
    assert_ne!(
        set_password(&bb, &site(&t), &invite, PW).await.status,
        303,
        "the older invite was cancelled"
    );
    let bb = Browser::new(&h, &[&t]);
    assert_eq!(set_password(&bb, &site(&t), &token, PW).await.status, 303);
    assert_eq!(sign_in_json(&h, &t, &full("bob", &t), PW).await.0, 200);
    let log = Value::from(audit(&h, &t).await).to_string();
    assert!(log.contains("member.reset_link_issued"), "{log}");
    assert!(log.contains("person:"), "{log}");
    assert!(!log.contains(&token) && !log.contains("token="), "{log}");

    // A member who signs in elsewhere has no password to reset.
    let (_, _) = embedded(&h, &t, "admin").await;
    let (_, members) = b.api(Method::GET, &papi(&t, "/members"), None, None).await;
    let other = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["login"].is_null())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, v) = b
        .api(
            Method::POST,
            &papi(&t, &format!("/members/{other}/reset-link")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(fields(&v), ["member"], "{v}");

    // Only for administrators: once demoted, Bob gets none.
    let (s, v) = b
        .api(
            Method::PATCH,
            &papi(&t, &format!("/members/{bob}")),
            Some(json!({ "role": "member" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = b
        .api(
            Method::POST,
            &papi(&t, &format!("/members/{bob}/reset-link")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(fields(&v), ["member"], "{v}");
    // Unknown member.
    let (s, _) = b
        .api(
            Method::POST,
            &papi(&t, &format!("/members/{}/reset-link", Uuid::new_v4())),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn last_admin_cannot_be_removed() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, ann) = signed_admin(&h, &t).await;
    let c = csrf(&b, &t).await;
    let me = papi(&t, &format!("/members/{ann}"));
    let (s, v) = b.api(Method::DELETE, &me, None, Some(&c)).await;
    assert_eq!(s, 409, "{v}");
    assert!(v.to_string().contains("last administrator"), "{v}");
    let (s, v) = b
        .api(
            Method::PATCH,
            &me,
            Some(json!({ "role": "member" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 409, "{v}");
    assert!(v.to_string().contains("last administrator"), "{v}");

    // With a second admin, that one can be demoted and removed, but not oneself.
    let (s, _) = b
        .api(
            Method::POST,
            &papi(&t, "/members/invite-admin"),
            Some(json!({ "login": "bob" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201);
    let (_, members) = b.api(Method::GET, &papi(&t, "/members"), None, None).await;
    let bob = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["login"] == full("bob", &t))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) = b.api(Method::DELETE, &me, None, Some(&c)).await;
    assert_eq!(s, 409);
    let (s, v) = b
        .api(
            Method::PATCH,
            &papi(&t, &format!("/members/{bob}")),
            Some(json!({ "role": "member" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = b
        .api(
            Method::DELETE,
            &papi(&t, &format!("/members/{bob}")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 204, "{v}");
    let (_, members) = b.api(Method::GET, &papi(&t, "/members"), None, None).await;
    assert_eq!(members.as_array().unwrap().len(), 1, "{members}");
}

#[tokio::test]
async fn member_role_gets_403_on_admin_routes() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    signed_admin(&h, &t).await;
    let (b, c) = embedded(&h, &t, "member").await;
    let id = Uuid::new_v4();
    let calls: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            "/members/invite-admin".into(),
            Some(json!({ "login": "eve" })),
        ),
        (Method::POST, format!("/members/{id}/reset-link"), None),
        (Method::GET, "/users".into(), None),
        (
            Method::POST,
            "/users".into(),
            Some(json!({ "login": "eve" })),
        ),
        (
            Method::PATCH,
            format!("/users/{id}"),
            Some(json!({ "display_name": "x" })),
        ),
        (Method::DELETE, format!("/users/{id}"), None),
        (Method::GET, "/inbound".into(), None),
        (
            Method::PATCH,
            "/inbound".into(),
            Some(json!({ "oauth": true })),
        ),
        (Method::GET, "/connect".into(), None),
        (Method::GET, "/projects/shop/verify".into(), None),
        (
            Method::POST,
            "/projects/shop/tools/list_orders/sample-assertion".into(),
            None,
        ),
    ];
    for (m, path, body) in calls {
        let (s, v) = b.api(m.clone(), &papi(&t, &path), body, Some(&c)).await;
        assert_eq!(s, 403, "{m} {path}: {v}");
        assert_eq!(v["error"]["code"], "forbidden", "{m} {path}: {v}");
    }
    // Nothing was made.
    let ts = h.state.store.tenant(
        h.state
            .store
            .operator()
            .tenant_by_slug(&t)
            .await
            .unwrap()
            .id,
    );
    assert!(ts.list_users().await.unwrap().is_empty());
    assert!(!ts.login_taken("eve").await.unwrap());
}

#[tokio::test]
async fn user_crud_and_cross_tenant_403() {
    let Some(h) = start().await else { return };
    let (t, other) = (uniq("t"), uniq("o"));
    let (b, _) = signed_admin(&h, &t).await;
    let c = csrf(&b, &t).await;
    signed_admin(&h, &other).await;
    let op = h.state.store.operator();
    let ts = h
        .state
        .store
        .tenant(op.tenant_by_slug(&t).await.unwrap().id);
    let os = h
        .state
        .store
        .tenant(op.tenant_by_slug(&other).await.unwrap().id);
    for (store, slug) in [(&ts, "shop"), (&ts, "crm"), (&os, "theirs")] {
        store
            .create_project(&forge_core::ProjectInput {
                name: slug.into(),
                slug: Some(slug.into()),
            })
            .await
            .unwrap();
    }
    let users = papi(&t, "/users");

    let (s, v) = b
        .api(
            Method::POST,
            &users,
            Some(json!({ "login": " dana ", "display_name": "Dana", "projects": ["shop"] })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["login"], full("dana", &t));
    assert_eq!(v["display_name"], "Dana");
    assert_eq!(v["projects"], json!(["shop"]));
    let id = v["id"].as_str().unwrap().to_owned();
    // Without a display name, the login stands in; without projects, all.
    let (s, v) = b
        .api(
            Method::POST,
            &users,
            Some(json!({ "login": "erin" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["display_name"], full("erin", &t));
    assert_eq!(v["projects"], Value::Null);
    let erin = v["id"].as_str().unwrap().to_owned();

    let (s, list) = b.api(Method::GET, &users, None, None).await;
    assert_eq!(s, 200, "{list}");
    let logins: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["login"].as_str().unwrap())
        .collect();
    assert_eq!(logins, [full("dana", &t), full("erin", &t)]);

    let one = papi(&t, &format!("/users/{id}"));
    let (s, v) = b
        .api(
            Method::PATCH,
            &one,
            Some(json!({ "display_name": "Dana S", "projects": ["shop", "crm"] })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["display_name"], "Dana S");
    assert_eq!(v["projects"], json!(["shop", "crm"]));
    let (s, v) = b
        .api(
            Method::PATCH,
            &one,
            Some(json!({ "projects": null })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["projects"], Value::Null);
    assert_eq!(v["display_name"], "Dana S");

    // Projects only from this tenant.
    let (s, v) = b
        .api(
            Method::PATCH,
            &one,
            Some(json!({ "projects": ["theirs"] })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(fields(&v), ["projects[0]"], "{v}");
    let (s, v) = b
        .api(
            Method::POST,
            &users,
            Some(json!({ "login": "fay", "projects": ["theirs"] })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");

    // Another tenant's users can't be reached from this one, nor this
    // tenant's from there.
    let theirs = os
        .add_user(
            &forge_store::NewTenantUser {
                login: "gus".into(),
                display_name: "Gus".into(),
                projects: None,
            },
            "test",
        )
        .await
        .unwrap();
    let there = papi(&t, &format!("/users/{}", theirs.id));
    let (s, _) = b
        .api(
            Method::PATCH,
            &there,
            Some(json!({ "display_name": "x" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 404);
    let (s, _) = b.api(Method::DELETE, &there, None, Some(&c)).await;
    assert_eq!(s, 404);
    assert_eq!(os.get_user(theirs.id).await.unwrap().display_name, "Gus");

    // Removing a user takes their keys with them.
    let p = ts.get_project_by_slug("shop").await.unwrap();
    ts.create_api_key(
        p.id,
        &forge_store::ApiKeyInput {
            name: "k".into(),
            tools: None,
            expires_at: None,
        },
        Some("test"),
        Some(forge_store::KeyOwner::User(erin.parse().unwrap())),
    )
    .await
    .unwrap();
    let (s, _) = b
        .api(
            Method::DELETE,
            &papi(&t, &format!("/users/{erin}")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 204);
    assert!(ts.list_api_keys(p.id).await.unwrap().is_empty());
    let (s, _) = b
        .api(
            Method::DELETE,
            &papi(&t, &format!("/users/{erin}")),
            None,
            Some(&c),
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn user_login_taken_is_409() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, _) = signed_admin(&h, &t).await;
    let c = csrf(&b, &t).await;
    let users = papi(&t, "/users");
    let (s, v) = b
        .api(
            Method::POST,
            &users,
            Some(json!({ "login": "dana" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    // Another user, an admin's login or a member's email: all taken.
    let email = full("carol@acme.test", &t);
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "member" }),
    )
    .await;
    let ts = h.state.store.tenant(
        h.state
            .store
            .operator()
            .tenant_by_slug(&t)
            .await
            .unwrap()
            .id,
    );
    for taken in ["DANA".to_owned(), "Ann".to_owned(), email.to_uppercase()] {
        let (s, v) = b
            .api(
                Method::POST,
                &users,
                Some(json!({ "login": taken })),
                Some(&c),
            )
            .await;
        assert_eq!(s, 409, "{taken}: {v}");
        assert_eq!(v["error"]["code"], "conflict", "{v}");
    }
    let (s, v) = b
        .api(
            Method::POST,
            &users,
            Some(json!({ "login": "  " })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(fields(&v), ["login"], "{v}");
    assert_eq!(ts.list_users().await.unwrap().len(), 1);
}

// ---- the subdomain switch (Task 10) --------------------------------------------

/// Status and body of a plain GET of `path` on `host`.
async fn raw_get(h: &Hosted, host: &str, path: &str) -> (u16, String) {
    let r = h.http(host).get(h.url(host, path)).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

#[tokio::test]
async fn switch_off_subdomain_404_path_works() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    // Signed in on the subdomain while it is still on.
    let (b, _) = signed_admin(&h, &t).await;
    assert_eq!(session(&b, &site(&t)).await.0, 200);
    let host = format!("{t}.{BASE}");
    assert_eq!(raw_get(&h, &host, "/auth/login?here=1").await.0, 200);

    // Switching it off takes effect at once (nothing is cached).
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "subdomain_enabled": false }),
    )
    .await;

    // The subdomain now looks like a slug nobody has: same status and body.
    let ghost = uniq("ghost");
    let ghost_host = format!("{ghost}.{BASE}");
    for path in ["/auth/login", "/mcp/shop", "/", "/portal/api/session"] {
        let off = raw_get(&h, &host, path).await;
        let unknown = raw_get(&h, &ghost_host, path).await;
        assert_eq!(off.0, 404, "{path}: {off:?}");
        assert_eq!(off, unknown, "{path} must look like an unknown tenant");
    }
    let (s, _) = session(&b, &site(&t)).await;
    assert_eq!(s, 404, "the old subdomain session is not reachable");

    // The path form works: sign-in page, MCP (401, not 404), and sign-in.
    let origin = format!("https://{BASE}/t/{t}");
    assert_eq!(
        raw_get(&h, BASE, &format!("/t/{t}/auth/login?here=1"))
            .await
            .0,
        200
    );
    assert_eq!(raw_get(&h, BASE, &format!("/t/{t}/mcp/shop")).await.0, 401);
    let fresh = Browser::new(&h, &[]);
    assert_eq!(
        sign_in(&fresh, &origin, &full("ann", &t), PW).await.status,
        303
    );
    assert_eq!(session(&fresh, &origin).await.0, 200);

    // Turning it back on restores the subdomain.
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "subdomain_enabled": true }),
    )
    .await;
    assert_eq!(raw_get(&h, &host, "/auth/login?here=1").await.0, 200);
    assert_eq!(session(&b, &site(&t)).await.0, 200);
}

#[tokio::test]
async fn links_use_path_form_when_off() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, admin) = with_admin(&h, &t, "root").await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop",
                "bundle": json!({ "version": 1, "auth_configs": [], "tools": [] }).to_string() }),
    )
    .await;
    let path_origin = format!("https://{BASE}/t/{t}");
    let sub_origin = site(&t);
    let endpoint = |v: &Value| v[0]["url"].as_str().unwrap().to_owned();
    let eps = h
        .ok(
            Method::GET,
            &format!("/tenants/{t}/mcp-endpoints"),
            Value::Null,
        )
        .await;
    // MCP addresses carry the port the caller used.
    let port = h.addr.port();
    assert_eq!(endpoint(&eps), format!("{sub_origin}:{port}/mcp/shop"));

    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "subdomain_enabled": false }),
    )
    .await;
    let eps = h
        .ok(
            Method::GET,
            &format!("/tenants/{t}/mcp-endpoints"),
            Value::Null,
        )
        .await;
    assert_eq!(
        endpoint(&eps),
        format!("https://{BASE}:{port}/t/{t}/mcp/shop")
    );
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/members/{admin}/reset-link"),
            Value::Null,
        )
        .await;
    token_of(v["url"].as_str().unwrap(), &path_origin);

    // The portal's connect page, reached on the path site, shows the path
    // form, and so does the OAuth metadata.
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/members/{admin}/reset-link"),
            Value::Null,
        )
        .await;
    let token = token_of(v["url"].as_str().unwrap(), &path_origin);
    let b = Browser::new(&h, &[]);
    let r = set_password(&b, &path_origin, &token, PW).await;
    assert_eq!(r.status, 303, "{}", r.body);
    let (s, v) = b
        .api(
            Method::GET,
            &format!("{path_origin}/portal/api/connect"),
            None,
            None,
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v[0]["endpoint"], format!("{path_origin}/mcp/shop"), "{v}");
    let (s, body) = raw_get(
        &h,
        BASE,
        &format!("/.well-known/oauth-authorization-server/t/{t}"),
    )
    .await;
    assert_eq!(s, 200, "{body}");
    let doc: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(doc["issuer"], path_origin, "{doc}");
}

#[tokio::test]
async fn existing_tenants_default_on() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let v = h
        .ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    assert_eq!(v["subdomain_enabled"], true, "{v}");
    let got = h
        .ok(Method::GET, &format!("/tenants/{t}"), Value::Null)
        .await;
    assert_eq!(got["subdomain_enabled"], true, "{got}");
    let host = format!("{t}.{BASE}");
    assert_eq!(raw_get(&h, &host, "/auth/login?here=1").await.0, 200);
    assert_eq!(raw_get(&h, &host, "/mcp/shop").await.0, 401);
    // Both forms work for a tenant with the switch on.
    assert_eq!(
        raw_get(&h, BASE, &format!("/t/{t}/auth/login?here=1"))
            .await
            .0,
        200
    );
}

/// A raw form post to `path` on tenant `t`'s site with these extra headers:
/// its status (redirects not followed).
async fn post_with(
    h: &Hosted,
    t: &str,
    path: &str,
    form: &[(&str, &str)],
    extra: &[(&str, &str)],
) -> u16 {
    let host = format!("{t}.{BASE}");
    let client = reqwest::Client::builder()
        .resolve(&host, h.addr)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut req = client
        .post(h.url(&host, path))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(enc(form));
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    req.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn link_form_with_origin_null_and_same_origin_fetch_site_works() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann").await;
    // What Chrome sends from the no-referrer link page.
    let browser = [("origin", "null"), ("sec-fetch-site", "same-origin")];
    let s = post_with(
        &h,
        &t,
        "/auth/link",
        &[("token", &token), ("password", PW)],
        &browser,
    )
    .await;
    assert_eq!(s, 303);
    let s = post_with(
        &h,
        &t,
        "/auth/password",
        &[("login", &full("ann", &t)), ("password", PW)],
        &browser,
    )
    .await;
    assert_eq!(s, 303);
    // Typed into the address bar / bookmarked: `none`.
    let s = post_with(
        &h,
        &t,
        "/auth/password",
        &[("login", &full("ann", &t)), ("password", PW)],
        &[("sec-fetch-site", "none")],
    )
    .await;
    assert_eq!(s, 303);
}

#[tokio::test]
async fn origin_null_without_fetch_site_refused() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann").await;
    let null = [("origin", "null")];
    let s = post_with(
        &h,
        &t,
        "/auth/link",
        &[("token", &token), ("password", PW)],
        &null,
    )
    .await;
    assert_eq!(s, 403);
    let s = post_with(
        &h,
        &t,
        "/auth/password",
        &[("login", &full("ann", &t)), ("password", PW)],
        &null,
    )
    .await;
    assert_eq!(s, 403);
    // The link is still usable from the site itself.
    let ours = site(&t);
    let s = post_with(
        &h,
        &t,
        "/auth/link",
        &[("token", &token), ("password", PW)],
        &[("origin", ours.as_str())],
    )
    .await;
    assert_eq!(s, 303);
}

#[tokio::test]
async fn same_site_fetch_site_refused() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann").await;
    // Another tenant's subdomain is the same site, not the same origin.
    let other = format!("https://{}.{BASE}", uniq("o"));
    let sibling = [("origin", other.as_str()), ("sec-fetch-site", "same-site")];
    let s = post_with(
        &h,
        &t,
        "/auth/link",
        &[("token", &token), ("password", PW)],
        &sibling,
    )
    .await;
    assert_eq!(s, 403);
    let s = post_with(
        &h,
        &t,
        "/auth/password",
        &[("login", &full("ann", &t)), ("password", PW)],
        &sibling,
    )
    .await;
    assert_eq!(s, 403);
    // Even if it claimed this site's origin.
    let ours = site(&t);
    let s = post_with(
        &h,
        &t,
        "/auth/password",
        &[("login", &full("ann", &t)), ("password", PW)],
        &[("origin", ours.as_str()), ("sec-fetch-site", "same-site")],
    )
    .await;
    assert_eq!(s, 403);
    let s = post_with(
        &h,
        &t,
        "/auth/password",
        &[("login", &full("ann", &t)), ("password", PW)],
        &[("sec-fetch-site", "cross-site")],
    )
    .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn new_logins_end_with_the_tenant() {
    let Some(h) = start().await else { return };
    let (t, t2) = (uniq("t"), uniq("t"));
    let (b, _) = signed_admin(&h, &t).await;
    let c = csrf(&b, &t).await;
    let users = papi(&t, "/users");
    let long = "x".repeat(254 - t.len());
    let typed = [
        ("ravi".to_owned(), 201, full("ravi", &t)),
        // Typed in full already, in any case: not doubled.
        (full("mira", &t), 201, full("mira", &t)),
        (format!("Zoe-{}", t.to_uppercase()), 201, format!("Zoe-{t}")),
        // The same name again, however it is typed.
        (full("RAVI", &t), 409, String::new()),
        // Nothing but the tenant, or too long with it.
        (format!("-{t}"), 422, String::new()),
        (long, 422, String::new()),
    ];
    for (login, status, saved) in typed {
        let body = json!({ "login": login });
        let (s, v) = b.api(Method::POST, &users, Some(body), Some(&c)).await;
        assert_eq!(s, status, "{login}: {v}");
        if s == 201 {
            assert_eq!(v["login"], saved);
        } else if s == 422 {
            assert_eq!(fields(&v), ["login"], "{v}");
        }
    }
    let (s, v) = b
        .api(
            Method::POST,
            &papi(&t, "/members/invite-admin"),
            Some(json!({ "login": "bob" })),
            Some(&c),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["login"], full("bob", &t));

    // The same person elsewhere has another login.
    let (b2, _) = signed_admin(&h, &t2).await;
    let c2 = csrf(&b2, &t2).await;
    let (s, v) = b2
        .api(
            Method::POST,
            &papi(&t2, "/users"),
            Some(json!({ "login": "ravi" })),
            Some(&c2),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["login"], full("ravi", &t2));

    // Signing in takes the full login.
    let fresh = Browser::new(&h, &[&t]);
    assert_eq!(sign_in(&fresh, &site(&t), "ann", PW).await.status, 401);
    let r = sign_in(&fresh, &site(&t), &full("ann", &t), PW).await;
    assert_eq!(r.status, 303);
}

/// Logins from before they carried the tenant keep working as they are.
#[tokio::test]
async fn older_logins_still_sign_in() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, id) = signed_admin(&h, &t).await;
    let tenant = h.state.store.operator().tenant_by_slug(&t).await.unwrap();
    let ts = h.state.store.tenant(tenant.id);
    let phc = {
        let a = ts.account_for_login(&full("ann", &t)).await.unwrap();
        a.unwrap().1.unwrap()
    };
    let identity = h
        .state
        .store
        .operator()
        .upsert_identity(
            "local",
            &format!("{}:{}", tenant.id.0, Uuid::new_v4()),
            None,
            None,
        )
        .await
        .unwrap();
    let old = Uuid::new_v4();
    ts.add_local_member(old, identity.id, "old-timer", MemberRole::Admin, "test")
        .await
        .unwrap();
    ts.set_password_hash(old, &phc).await.unwrap();
    assert_ne!(old, id);
    let b = Browser::new(&h, &[&t]);
    let r = sign_in(&b, &site(&t), "old-timer", PW).await;
    assert_eq!(r.status, 303, "{}", r.body);
}

#[tokio::test]
async fn slug_cant_be_changed() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let path = format!("/tenants/{t}");
    for slug in [json!("other"), json!(null), json!(7)] {
        let body = json!({ "slug": slug, "name": "Renamed" });
        let (s, v) = h.api(Method::PATCH, &path, BOOT, body).await;
        assert_eq!(s, 422, "{v}");
        assert_eq!(fields(&v), ["slug"], "{v}");
        assert!(v.to_string().contains("can't be changed"), "{v}");
    }
    let v = h.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(v["name"], t, "nothing was changed");
    // Sending the whole tenant back is fine.
    let v = h
        .ok(
            Method::PATCH,
            &path,
            json!({ "slug": t, "name": "Renamed" }),
        )
        .await;
    assert_eq!(v["name"], "Renamed");
}

// ---- changing one's own password ------------------------------------------------

const NEW: &str = "a much better passphrase";

/// Sends the change-password form of `b`, signed in at tenant `t`.
async fn change(b: &Browser, t: &str, fields: [&str; 4]) -> Page {
    let names = ["csrf", "current", "password", "password2"];
    let f: Vec<(&str, &str)> = names.into_iter().zip(fields).collect();
    let url = format!("{}/auth/change-password", site(t));
    hosted_common::accounts::post(b, &url, &f).await
}

/// Whether `ann` can sign in with `pw`.
async fn works(h: &Hosted, t: &str, pw: &str) -> bool {
    let b = Browser::new(h, &[t]);
    let f = [("login", &*full("ann", t)), ("password", pw)];
    let url = format!("{}/auth/password", site(t));
    let r = hosted_common::accounts::post(&b, &url, &f).await;
    r.status == 303
}

#[tokio::test]
async fn changes_password_and_ends_other_sessions() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, id) = signed_admin(&h, &t).await;
    let other = Browser::new(&h, &[&t]);
    let ann = full("ann", &t);
    assert_eq!(sign_in(&other, &site(&t), &ann, PW).await.status, 303);
    let path = format!("/tenants/{t}/members/{id}/reset-link");
    let link = h.ok(Method::POST, &path, Value::Null).await;
    let open = token_of(link["url"].as_str().unwrap(), &site(&t));

    let page = b.get(&format!("{}/auth/change-password", site(&t))).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Change your password"), "{}", page.body);
    assert!(page.body.contains(&ann), "{}", page.body);
    assert_eq!(page.headers["cache-control"], "no-store");
    let token = hidden(&page, "csrf");
    let r = change(&b, &t, [&token, PW, NEW, NEW]).await;
    assert_eq!(r.status, 303, "{}", r.body);
    assert_eq!(
        r.location.unwrap(),
        format!("{}/?password=changed", site(&t))
    );
    assert!(!works(&h, &t, PW).await);
    assert!(works(&h, &t, NEW).await);
    assert_eq!(session(&b, &site(&t)).await.0, 200, "this session stays");
    assert_eq!(session(&other, &site(&t)).await.0, 401);
    let fresh = Browser::new(&h, &[&t]);
    let r = set_password(&fresh, &site(&t), &open, "one more passphrase").await;
    assert_eq!(r.status, 410, "open links are dead");
    let log = audit(&h, &t).await;
    let e = log
        .iter()
        .find(|e| e["action"] == "member.password_changed")
        .unwrap();
    assert_eq!(e["target"], id.to_string());
    assert!(e["actor"].as_str().unwrap().starts_with("person:"));
    let log = Value::from(log).to_string();
    assert!(!log.contains(PW) && !log.contains(NEW));
}

#[tokio::test]
async fn wrong_current_password_counts_toward_lockout() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, id) = signed_admin(&h, &t).await;
    let token = csrf(&b, &t).await;
    for i in 1..=5 {
        let r = change(&b, &t, [&token, "not my password", NEW, NEW]).await;
        assert_eq!(r.status, 422, "{}", r.body);
        assert!(r.body.contains("current-error"), "{}", r.body);
        assert!(!r.body.contains("not my password"));
        assert_eq!(h.failures(id).await.0, i % 5, "after {i}");
    }
    assert!(h.failures(id).await.1);
    let r = change(&b, &t, [&token, PW, NEW, NEW]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    // Still their session; nothing changed.
    assert_eq!(session(&b, &site(&t)).await.0, 200);
    let ts = h.tenant_store(&t).await;
    let (_, hash) = ts
        .account_for_login(&full("ann", &t))
        .await
        .unwrap()
        .unwrap();
    assert!(forge_hosted::password::verify_password(PW, hash.as_deref()));
}

#[tokio::test]
async fn changing_a_password_shares_the_sign_in_limits() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, _) = signed_admin(&h, &t).await;
    let token = csrf(&b, &t).await;
    // Refused for the new password, so nothing is counted as a wrong one.
    for _ in 0..10 {
        let r = change(&b, &t, [&token, PW, "short", "short"]).await;
        assert_eq!(r.status, 422, "{}", r.body);
    }
    let r = change(&b, &t, [&token, PW, NEW, NEW]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert!(!works(&h, &t, NEW).await);
}

#[tokio::test]
async fn new_password_rules_apply() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (_, token) = invited(&h, &t, "ann-the-administrator").await;
    let b = Browser::new(&h, &[&t]);
    assert_eq!(set_password(&b, &site(&t), &token, PW).await.status, 303);
    let token = csrf(&b, &t).await;
    let login = full("ann-the-administrator", &t);
    for (new, again, says) in [
        ("short", "short", "at least 12"),
        ("passwordpassword", "passwordpassword", "too common"),
        (&login, &login, "username"),
        ("ann-the-administrator", "ann-the-administrator", "username"),
        (NEW, "something else entirely", "don&#39;t match"),
    ] {
        let r = change(&b, &t, [&token, PW, new, again]).await;
        assert_eq!(r.status, 422, "{new}: {}", r.body);
        assert!(r.body.contains(says), "{new}: {}", r.body);
        assert!(!r.body.contains(NEW), "passwords aren't sent back");
    }
    let fresh = Browser::new(&h, &[&t]);
    assert_eq!(sign_in(&fresh, &site(&t), &login, PW).await.status, 303);
}

#[tokio::test]
async fn needs_a_session_and_csrf() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    let (b, _) = signed_admin(&h, &t).await;
    let url = format!("{}/auth/change-password", site(&t));
    let to_sign_in = format!("{}/auth/login?next=%2Fauth%2Fchange-password", site(&t));
    let nobody = Browser::new(&h, &[&t]);
    let r = nobody.get(&url).await;
    assert_eq!((r.status, r.location), (303, Some(to_sign_in.clone())));
    let r = change(&nobody, &t, ["x", PW, NEW, NEW]).await;
    assert_eq!((r.status, r.location), (303, Some(to_sign_in)));
    let mine = csrf(&b, &t).await;
    for wrong in ["", "x", &mine[1..]] {
        let r = change(&b, &t, [wrong, PW, NEW, NEW]).await;
        assert_eq!(r.status, 403, "{}", r.body);
    }
    assert!(works(&h, &t, PW).await);
    // Signing in comes back here.
    let f = [
        ("login", &*full("ann", &t)),
        ("password", PW),
        ("next", "/auth/change-password"),
    ];
    let r =
        hosted_common::accounts::post(&nobody, &format!("{}/auth/password", site(&t)), &f).await;
    assert_eq!(r.location, Some(url));
}

#[tokio::test]
async fn provider_people_are_told_who_manages_it() {
    let Some(h) = start().await else { return };
    let t = uniq("t");
    signed_admin(&h, &t).await;
    let (b, token) = embedded(&h, &t, "member").await;
    let r = b.get(&format!("{}/auth/change-password", site(&t))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body.contains("Your organization manages your password"),
        "{}",
        r.body
    );
    assert!(!r.body.contains("<form"), "{}", r.body);
    let r = change(&b, &t, [&token, PW, NEW, NEW]).await;
    assert!(!r.body.contains("<form"), "{}", r.body);
    assert_ne!(r.status, 303);
}
