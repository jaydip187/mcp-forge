//! Tenant users who can sign in: getting a sign-in, what they see, and who
//! they are to APIs.

mod hosted_common;

use forge_core::TenantId;
use hosted_common::accounts::{me, post, sign_in, site, uniq, PW};
use hosted_common::browser::Browser;
use hosted_common::{call, Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Someone signed in to the portal.
struct Web {
    b: Browser,
    api: String,
    csrf: String,
}

impl Web {
    async fn open(b: Browser, t: &str) -> Self {
        let api = format!("{}/portal/api", site(t));
        let (s, v) = b
            .api(Method::GET, &format!("{api}/session"), None, None)
            .await;
        assert_eq!(s, 200, "{v}");
        let csrf = v["csrf"].as_str().unwrap().to_owned();
        Self { b, api, csrf }
    }

    async fn call(&self, m: Method, path: &str, body: Value) -> (u16, Value) {
        let body = (!body.is_null()).then_some(body);
        self.b
            .api(m, &format!("{}{path}", self.api), body, Some(&self.csrf))
            .await
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.call(Method::GET, path, Value::Null).await
    }

    async fn ok(&self, m: Method, path: &str, body: Value) -> Value {
        let (s, v) = self.call(m.clone(), path, body).await;
        assert!((200..300).contains(&s), "{m} {path}: {s} {v}");
        v
    }
}

/// A tenant with projects `shop` (its tool `list_orders` tells `upstream`
/// who calls) and `crm`, and its admin signed in.
struct World {
    h: Hosted,
    t: String,
    tid: TenantId,
    admin: Web,
    upstream: MockServer,
}

async fn world() -> Option<World> {
    let h = Hosted::start(env!("CARGO_CRATE_NAME"), true).await?;
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "orders": ["A-1"] })))
        .mount(&upstream)
        .await;
    let (t, _) = h.admin().await;
    let tool = |name: &str| {
        json!({
            "name": name, "description": "List my orders", "enabled": true,
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/orders" },
            "auth": "who"
        })
    };
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "who",
            "kind": { "type": "identity_assertion", "audience": "https://api.example.com" },
            "secret_ref": "env:SVC_KEY"
        }],
        "tools": [tool("list_orders"), tool("list_more")]
    });
    for (slug, bundle) in [("shop", bundle), ("crm", json!({ "version": 1 }))] {
        h.ok(
            Method::POST,
            &format!("/tenants/{t}/projects?dry_run=false"),
            json!({ "slug": slug, "name": slug, "bundle": bundle.to_string() }),
        )
        .await;
    }
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/SVC_KEY"),
        json!({ "value": "svc-secret-1" }),
    )
    .await;
    for tool in ["list_orders", "list_more"] {
        h.ok(
            Method::PATCH,
            &format!("/tenants/{t}/projects/shop/tools/{tool}"),
            json!({ "enabled": true }),
        )
        .await;
    }
    h.allow_keys(&t).await;
    let b = Browser::new(&h, &[&t]);
    let admin = signed(b, &t, &format!("ann-{t}"), PW).await;
    Some(World {
        tid: h.tenant_id(&t).await,
        h,
        t,
        admin,
        upstream,
    })
}

/// `b` signed in at `/login`.
async fn signed(b: Browser, t: &str, login: &str, pw: &str) -> Web {
    let r = sign_in(&b, login, pw).await;
    assert_eq!(r.status, 303, "{}", r.body);
    b.follow_until(r.location.as_deref().unwrap(), |u| u.path() == "/")
        .await;
    Web::open(b, t).await
}

impl World {
    /// A user named `name`: (id, full login).
    async fn user(&self, name: &str, projects: Value) -> (String, String) {
        let body = json!({ "login": name, "display_name": name, "projects": projects });
        let u = self.admin.ok(Method::POST, "/users", body).await;
        (
            u["id"].as_str().unwrap().to_owned(),
            u["login"].as_str().unwrap().to_owned(),
        )
    }

    async fn link(&self, user: &str) -> Value {
        let path = format!("/users/{user}/sign-in-link");
        let (s, v) = self.admin.call(Method::POST, &path, Value::Null).await;
        assert_eq!(s, 201, "{v}");
        v
    }

    /// Uses a password link the way its page does.
    async fn use_link(&self, link: &Value, pw: &str) -> u16 {
        let b = Browser::new(&self.h, &[&self.t]);
        let token = link["url"]
            .as_str()
            .unwrap()
            .split("token=")
            .nth(1)
            .unwrap();
        let f = [("token", token), ("password", pw), ("password2", pw)];
        post(&b, &format!("{}/auth/link", site(&self.t)), &f)
            .await
            .status
    }

    /// A user with a sign-in, signed in: (id, login, their portal).
    async fn signed_user(&self, name: &str, projects: Value) -> (String, String, Web) {
        let (id, login) = self.user(name, projects).await;
        assert_eq!(self.use_link(&self.link(&id).await, PW).await, 303);
        let web = self.web(&login, PW).await;
        (id, login, web)
    }

    async fn web(&self, login: &str, pw: &str) -> Web {
        signed(Browser::new(&self.h, &[&self.t]), &self.t, login, pw).await
    }

    async fn listed(&self, user: &str) -> Value {
        let (_, all) = self.admin.get("/users").await;
        all.as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == user)
            .unwrap()
            .clone()
    }

    async fn key(&self, user: &str, project: &str) -> String {
        let body = json!({ "name": "agent", "owner": { "user": user } });
        self.admin
            .ok(Method::POST, &format!("/projects/{project}/keys"), body)
            .await["key"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn call_tool(&self, token: &str) -> (bool, String) {
        let c = self.h.connect(&self.t, "shop", token).await;
        let r = call(&c, "list_orders").await;
        c.cancel().await.unwrap();
        r
    }
}

// ---- giving a sign-in ------------------------------------------------------------

#[tokio::test]
async fn user_sets_a_password_and_signs_in() {
    let Some(w) = world().await else { return };
    let (id, login) = w.user("ravi", json!(["shop"])).await;
    assert_eq!(w.listed(&id).await["sign_in"], "none");
    let link = w.link(&id).await;
    assert_eq!(link["login"], login.as_str());
    assert_eq!(link["kind"], "invite");
    assert!(link["expires_at"].is_string(), "{link}");
    let url = link["url"].as_str().unwrap();
    assert!(
        url.starts_with(&format!("{}/auth/link?token=", site(&w.t))),
        "{url}"
    );
    assert_eq!(w.listed(&id).await["sign_in"], "invited");
    assert_eq!(w.use_link(&link, PW).await, 303);
    assert_eq!(w.listed(&id).await["sign_in"], "active");

    let web = w.web(&login, PW).await;
    let (_, s) = web.get("/session").await;
    assert_eq!(s["role"], "member");
    assert_eq!(s["login"], login.as_str());
    assert_eq!(s["can_change_password"], true);
    let (_, servers) = web.get("/projects").await;
    assert_eq!(servers.as_array().unwrap().len(), 1, "{servers}");
    assert_eq!(servers[0]["slug"], "shop");
}

#[tokio::test]
async fn second_link_cancels_the_first() {
    let Some(w) = world().await else { return };
    let (id, _) = w.user("ravi", Value::Null).await;
    let (first, second) = (w.link(&id).await, w.link(&id).await);
    assert_eq!(w.use_link(&first, PW).await, 410);
    assert_eq!(w.use_link(&second, PW).await, 303);
}

#[tokio::test]
async fn reset_signs_out_everywhere() {
    let Some(w) = world().await else { return };
    let (id, login, web) = w.signed_user("ravi", Value::Null).await;
    let link = w.link(&id).await;
    assert_eq!(link["kind"], "reset");
    // Still signed in until the link is used.
    assert_eq!(web.get("/session").await.0, 200);
    let new = "a brand new passphrase";
    assert_eq!(w.use_link(&link, new).await, 303);
    assert_eq!(web.get("/session").await.0, 401);
    let b = Browser::new(&w.h, &[&w.t]);
    assert_eq!(sign_in(&b, &login, PW).await.status, 401);
    assert_eq!(sign_in(&b, &login, new).await.status, 303);
}

#[tokio::test]
async fn two_links_at_once_make_one_member() {
    let Some(w) = world().await else { return };
    let (id, _) = w.user("ravi", Value::Null).await;
    let (a, b) = tokio::join!(w.link(&id), w.link(&id));
    let used = [w.use_link(&a, PW).await, w.use_link(&b, PW).await];
    assert!(used.contains(&303) && used.contains(&410), "{used:?}");
    let members: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tenant_members WHERE tenant_id = $1 AND role = 'member'",
    )
    .bind(w.tid.0.to_string())
    .fetch_one(forge_store::pg_test::operator_pool(&w.h.state.store))
    .await
    .unwrap();
    assert_eq!(members, 1);
}

#[tokio::test]
async fn turning_off_keeps_the_keys() {
    let Some(w) = world().await else { return };
    let (id, login, web) = w.signed_user("ravi", Value::Null).await;
    let key = w.key(&id, "shop").await;
    let path = format!("/users/{id}/sign-in");
    let (s, _) = w.admin.call(Method::DELETE, &path, Value::Null).await;
    assert_eq!(s, 204);
    assert_eq!(web.get("/session").await.0, 401);
    let b = Browser::new(&w.h, &[&w.t]);
    assert_eq!(sign_in(&b, &login, PW).await.status, 401);
    assert_eq!(w.listed(&id).await["sign_in"], "none");
    let (is_error, text) = w.call_tool(&key).await;
    assert!(!is_error, "{text}");
    // Once more is fine, and it can come back.
    let (s, _) = w.admin.call(Method::DELETE, &path, Value::Null).await;
    assert_eq!(s, 204);
    assert_eq!(w.link(&id).await["kind"], "invite");
}

#[tokio::test]
async fn only_admins_with_csrf() {
    let Some(w) = world().await else { return };
    let (id, _, web) = w.signed_user("ravi", Value::Null).await;
    for (m, path) in [
        (Method::POST, format!("/users/{id}/sign-in-link")),
        (Method::DELETE, format!("/users/{id}/sign-in")),
    ] {
        assert_eq!(web.call(m.clone(), &path, Value::Null).await.0, 403);
        let url = format!("{}{path}", w.admin.api);
        let (s, v) = w.admin.b.api(m.clone(), &url, None, None).await;
        assert_eq!((s, v["error"]["code"].as_str()), (403, Some("csrf")));
        let nobody = Browser::new(&w.h, &[&w.t]);
        assert_eq!(nobody.api(m, &url, None, None).await.0, 401);
    }
    assert_eq!(w.listed(&id).await["sign_in"], "active");
}

#[tokio::test]
async fn other_tenants_user_is_404() {
    let Some(w) = world().await else { return };
    let (other, _) = w.h.admin().await;
    let p = w.h.person(&other, &uniq("sam"), Some(PW)).await;
    for id in [p.user, Uuid::new_v4()] {
        let link = format!("/users/{id}/sign-in-link");
        assert_eq!(w.admin.call(Method::POST, &link, Value::Null).await.0, 404);
        let off = format!("/users/{id}/sign-in");
        assert_eq!(w.admin.call(Method::DELETE, &off, Value::Null).await.0, 404);
    }
    let store = w.h.state.store.tenant(p.tenant);
    assert_eq!(
        store.get_user(p.user).await.unwrap().member_id,
        Some(p.member)
    );
}

#[tokio::test]
async fn linked_member_is_hidden() {
    let Some(w) = world().await else { return };
    let (id, login, web) = w.signed_user("ravi", Value::Null).await;
    let user = w.h.state.store.tenant(w.tid);
    let member = user
        .get_user(id.parse().unwrap())
        .await
        .unwrap()
        .member_id
        .unwrap();
    let (_, list) = w.admin.get("/members").await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let op = format!("/tenants/{}/members", w.t);
    let list = w.h.ok(Method::GET, &op, Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert!(!list.to_string().contains(&login));

    let one = format!("/members/{member}");
    let reset = format!("{one}/reset-link");
    let role = json!({ "role": "admin" });
    for (m, path, body) in [
        (Method::PATCH, &one, role),
        (Method::DELETE, &one, Value::Null),
        (Method::POST, &reset, Value::Null),
    ] {
        let (s, v) = w.admin.call(m.clone(), path, body.clone()).await;
        assert_eq!(s, 404, "portal {m} {path}: {v}");
        let path = format!("/tenants/{}{path}", w.t);
        let (s, v) = w.h.api(m.clone(), &path, BOOT, body).await;
        assert_eq!(s, 404, "operator {m} {path}: {v}");
    }
    // Nor can a key be given to that side of them.
    let body = json!({ "name": "agent", "owner": { "member": member } });
    let path = format!("/tenants/{}/projects/shop/keys", w.t);
    let (s, v) = w.h.api(Method::POST, &path, BOOT, body).await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(web.get("/session").await.1["role"], "member");
}

#[tokio::test]
async fn actions_are_audited_without_the_link() {
    let Some(w) = world().await else { return };
    let (id, login) = w.user("ravi", Value::Null).await;
    let link = w.link(&id).await;
    let off = format!("/users/{id}/sign-in");
    w.admin.call(Method::DELETE, &off, Value::Null).await;
    let path = format!("/audit?tenant={}", w.t);
    let log = w.h.ok(Method::GET, &path, Value::Null).await;
    for action in ["user.sign_in_link_issued", "user.sign_in_removed"] {
        let e = log
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["action"] == action)
            .unwrap_or_else(|| panic!("no {action} in {log}"));
        assert_eq!(e["target"], id.as_str());
        assert_eq!(e["details"]["login"], login.as_str());
        assert!(e["actor"].as_str().unwrap().starts_with("person:"));
    }
    let token = link["url"]
        .as_str()
        .unwrap()
        .split("token=")
        .nth(1)
        .unwrap();
    assert!(!log.to_string().contains(token));
}

#[tokio::test]
async fn removing_the_user_ends_it() {
    let Some(w) = world().await else { return };
    let (id, login, web) = w.signed_user("ravi", Value::Null).await;
    let (s, _) = w
        .admin
        .call(Method::DELETE, &format!("/users/{id}"), Value::Null)
        .await;
    assert_eq!(s, 204);
    assert_eq!(web.get("/session").await.0, 401);
    let b = Browser::new(&w.h, &[&w.t]);
    assert_eq!(sign_in(&b, &login, PW).await.status, 401);
    assert_eq!(me(&web.b, &site(&w.t)).await.0, 401);
}
