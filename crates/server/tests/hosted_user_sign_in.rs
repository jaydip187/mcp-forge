//! Tenant users who can sign in: getting a sign-in, what they see, and who
//! they are to APIs.

mod hosted_common;

use base64::Engine as _;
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
/// who calls, `refund` needs approval, `repos` needs a personal connection)
/// and `crm`, and its admin signed in.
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
    let tool = |name: &str, auth: &str| {
        json!({
            "name": name, "description": "List my orders", "enabled": true,
            "require_approval": name == "refund",
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": format!("/{name}") },
            "auth": auth
        })
    };
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "who",
            "kind": { "type": "identity_assertion", "audience": "https://api.example.com" },
            "secret_ref": "env:SVC_KEY"
        }, {
            "name": "gh",
            "kind": {
                "type": "oauth2_authorization_code",
                "auth_url": format!("{}/authorize", upstream.uri()),
                "token_url": format!("{}/token", upstream.uri()),
                "client_id": "forge"
            },
            "secret_ref": "env:SVC_KEY"
        }],
        "tools": [
            tool("list_orders", "who"), tool("list_more", "who"),
            tool("refund", "who"), tool("repos", "gh")
        ]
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
    for tool in ["list_orders", "list_more", "refund", "repos"] {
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
        self.call_named(token, "list_orders").await
    }

    async fn call_named(&self, token: &str, tool: &str) -> (bool, String) {
        let c = self.h.connect(&self.t, "shop", token).await;
        let r = call(&c, tool).await;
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

// ---- one person by key and by app ------------------------------------------------

impl World {
    /// The person the upstream was told about in its last request.
    async fn told(&self) -> Value {
        let all = self.upstream.received_requests().await.unwrap();
        let jwt = all.last().unwrap().headers["x-forge-identity"]
            .to_str()
            .unwrap()
            .to_owned();
        let body = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(jwt.split('.').nth(1).unwrap())
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// The identity of a user's sign-in.
    async fn identity(&self, user: &str) -> Uuid {
        let ts = self.h.state.store.tenant(self.tid);
        let u = ts.get_user(user.parse().unwrap()).await.unwrap();
        let m = ts.get_member(u.member_id.unwrap()).await.unwrap();
        m.identity_id.unwrap()
    }

    /// An app's access token for `shop`, allowed by `identity`.
    async fn app(&self, identity: Uuid) -> String {
        let ts = self.h.state.store.tenant(self.tid);
        let shop = ts.get_project_by_slug("shop").await.unwrap();
        let (client, _) = ts
            .register_oauth_client("Claude", &["https://claude.ai/cb".into()], "none")
            .await
            .unwrap();
        ts.create_oauth_grant(
            &client.client_id,
            shop.id,
            None,
            Some(identity),
            chrono::Duration::hours(1),
            chrono::Duration::days(30),
        )
        .await
        .unwrap()
        .access_token
    }

    /// An ordinary member (not a user), signed in.
    async fn member(&self) -> Web {
        let link = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/embed-sessions", self.t),
                json!({ "subject": uniq("sub"), "role": "member" }),
            )
            .await;
        let b = Browser::new(&self.h, &[&self.t]);
        b.follow(link["url"].as_str().unwrap()).await;
        Web::open(b, &self.t).await
    }
}

#[tokio::test]
async fn same_subject_and_login_by_key_and_by_app() {
    let Some(w) = world().await else { return };
    let (id, login, _) = w.signed_user("ravi", Value::Null).await;
    let key = w.key(&id, "shop").await;
    let app = w.app(w.identity(&id).await).await;
    for token in [key, app] {
        let (is_error, text) = w.call_tool(&token).await;
        assert!(!is_error, "{text}");
        let who = w.told().await;
        assert_eq!(who["sub"], format!("user|{id}"));
        assert_eq!(who["login"], login.as_str());
        assert!(who.get("email").is_none(), "{who}");
    }
}

#[tokio::test]
async fn user_without_sign_in_is_unchanged() {
    let Some(w) = world().await else { return };
    let (id, login) = w.user("ravi", Value::Null).await;
    let key = w.key(&id, "shop").await;
    let (is_error, text) = w.call_tool(&key).await;
    assert!(!is_error, "{text}");
    let who = w.told().await;
    assert_eq!(who["sub"], format!("user|{id}"));
    assert_eq!(who["login"], login.as_str());
    let (is_error, text) = w.call_named(&key, "repos").await;
    assert!(is_error);
    assert!(text.contains("needs a person who signs in"), "{text}");
}

#[tokio::test]
async fn own_key_call_waits_for_its_user() {
    let Some(w) = world().await else { return };
    let (id, login, ravi) = w.signed_user("ravi", Value::Null).await;
    let (_, _, sam) = w.signed_user("sam", Value::Null).await;
    let key = w.key(&id, "shop").await;
    let c = w.h.connect(&w.t, "shop", &key).await;
    let asked = tokio::spawn(async move { call(&c, "refund").await });
    let mut mine = json!([]);
    for _ in 0..100 {
        mine = ravi.get("/approvals").await.1;
        if mine != json!([]) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let wait = &mine[0];
    assert_eq!(wait["asked_by"], login.as_str(), "{mine}");
    assert_eq!(sam.get("/approvals").await.1, json!([]));
    let path = format!("/approvals/{}/approve", wait["id"].as_str().unwrap());
    let (s, _) = sam.call(Method::POST, &path, Value::Null).await;
    assert_eq!(s, 404);
    let (s, _) = ravi.call(Method::POST, &path, Value::Null).await;
    assert_eq!(s, 204);
    let (is_error, text) = asked.await.unwrap();
    assert!(!is_error, "{text}");
}

#[tokio::test]
async fn linked_key_uses_their_connection() {
    let Some(w) = world().await else { return };
    let (id, _, _) = w.signed_user("ravi", Value::Null).await;
    let key = w.key(&id, "shop").await;
    let (is_error, text) = w.call_named(&key, "repos").await;
    assert!(is_error);
    assert!(text.contains("isn't connected yet"), "{text}");

    let ts = w.h.state.store.tenant(w.tid);
    let shop = ts.get_project_by_slug("shop").await.unwrap();
    let auths = ts.list_auth_configs(shop.id).await.unwrap();
    let gh = auths.iter().find(|a| a.name == "gh").unwrap().id;
    let token = forge_store::OAuthToken {
        access_token: "ravi-gh-token".into(),
        refresh_token: None,
        expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
        scope: None,
        connected_at: chrono::Utc::now(),
        connected_by: None,
    };
    let who = Some(w.identity(&id).await);
    let tokens = &w.h.state.exec.tokens;
    tokens.put(&ts, gh, who, &token).await.unwrap();
    let (is_error, text) = w.call_named(&key, "repos").await;
    assert!(!is_error, "{text}");
    let sent = w.upstream.received_requests().await.unwrap();
    assert_eq!(
        sent.last().unwrap().headers["authorization"],
        "Bearer ravi-gh-token"
    );
}

#[tokio::test]
async fn turning_off_returns_the_key_to_before() {
    let Some(w) = world().await else { return };
    let (id, login, _) = w.signed_user("ravi", Value::Null).await;
    let key = w.key(&id, "shop").await;
    let app = w.app(w.identity(&id).await).await;
    let off = format!("/users/{id}/sign-in");
    w.admin.ok(Method::DELETE, &off, Value::Null).await;
    let (is_error, text) = w.call_tool(&key).await;
    assert!(!is_error, "{text}");
    let who = w.told().await;
    assert_eq!(who["sub"], format!("user|{id}"));
    assert_eq!(who["login"], login.as_str());
    let (is_error, text) = w.call_named(&key, "repos").await;
    assert!(is_error);
    assert!(text.contains("needs a person who signs in"), "{text}");
    // The app they allowed is cut off with the sign-in.
    let r =
        w.h.http(&format!("{}.{}", w.t, hosted_common::BASE))
            .post(w.h.url(&format!("{}.{}", w.t, hosted_common::BASE), "/mcp/shop"))
            .bearer_auth(app)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn key_limits_still_apply() {
    let Some(w) = world().await else { return };
    let (id, _, _) = w.signed_user("ravi", json!(["shop"])).await;
    let body = json!({ "name": "one", "tools": ["list_orders"], "owner": { "user": id } });
    let key = w.admin.ok(Method::POST, "/projects/shop/keys", body).await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = w.h.connect(&w.t, "shop", &key).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1, "{tools:?}");
    c.cancel().await.unwrap();
    let body = json!({ "name": "no", "owner": { "user": id } });
    let (s, _) = w.admin.call(Method::POST, "/projects/crm/keys", body).await;
    assert_eq!(s, 422);
    // Taking the project away stops the key.
    let to_crm = json!({ "projects": ["crm"] });
    w.admin
        .ok(Method::PATCH, &format!("/users/{id}"), to_crm)
        .await;
    let host = format!("{}.{}", w.t, hosted_common::BASE);
    let r =
        w.h.http(&host)
            .post(w.h.url(&host, "/mcp/shop"))
            .bearer_auth(key)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 401);
}

// ---- what they see ---------------------------------------------------------------

#[tokio::test]
async fn users_get_no_call_log() {
    let Some(w) = world().await else { return };
    let (_, _, ravi) = w.signed_user("ravi", Value::Null).await;
    let (_, s) = ravi.get("/session").await;
    assert_eq!(
        s["pages"],
        json!([
            "overview",
            "servers",
            "connections",
            "apps",
            "approvals",
            "my-keys"
        ])
    );
    assert_eq!(ravi.get("/calls?project=shop").await.0, 403);
    for web in [&w.member().await, &w.admin] {
        let (_, s) = web.get("/session").await;
        let pages = s["pages"].as_array().unwrap();
        assert!(pages.contains(&json!("calls")) && pages.contains(&json!("my-keys")));
        assert_eq!(web.get("/calls?project=shop").await.0, 200);
    }
}

#[tokio::test]
async fn my_keys_lists_only_mine() {
    let Some(w) = world().await else { return };
    let (id, _, ravi) = w.signed_user("ravi", Value::Null).await;
    let (other, _, sam) = w.signed_user("sam", Value::Null).await;
    let (key, _) = (w.key(&id, "shop").await, w.key(&other, "crm").await);
    let (s, mine) = ravi.get("/my-keys").await;
    assert_eq!(s, 200, "{mine}");
    assert_eq!(mine.as_array().unwrap().len(), 1, "{mine}");
    let mut fields: Vec<&String> = mine[0].as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(
        fields,
        [
            "created_at",
            "expires_at",
            "last_used_at",
            "name",
            "prefix",
            "project"
        ]
    );
    assert_eq!(
        (&mine[0]["name"], &mine[0]["project"]),
        (&json!("agent"), &json!("shop"))
    );
    assert!(!mine.to_string().contains(&key));
    assert_eq!(sam.get("/my-keys").await.1[0]["project"], "crm");
    // Someone who isn't a user sees the keys given to them as a member.
    assert_eq!(w.member().await.get("/my-keys").await.1, json!([]));
    assert_eq!(w.admin.get("/my-keys").await.1, json!([]));
    let me = w.admin.get("/session").await.1["member_id"].clone();
    let body = json!({ "name": "mine", "owner": { "member": me } });
    w.admin.ok(Method::POST, "/projects/shop/keys", body).await;
    assert_eq!(w.admin.get("/my-keys").await.1[0]["name"], "mine");
}

#[tokio::test]
async fn user_cannot_reach_admin_routes_or_other_projects() {
    let Some(w) = world().await else { return };
    let (_, _, ravi) = w.signed_user("ravi", json!(["crm"])).await;
    let id = Uuid::new_v4();
    let user = json!({ "login": "x", "display_name": "x" });
    let routes = [
        ("PATCH", "/projects/crm/tools/x".to_owned(), json!({})),
        (
            "POST",
            "/projects".into(),
            json!({ "slug": "x", "name": "x" }),
        ),
        ("DELETE", "/projects/crm".into(), Value::Null),
        ("GET", "/secrets".into(), Value::Null),
        ("PUT", "/secrets/A".into(), json!({ "value": "x" })),
        ("DELETE", "/secrets/A".into(), Value::Null),
        ("GET", "/secrets/A/versions".into(), Value::Null),
        ("POST", "/secrets/A/restore".into(), json!({ "version": 1 })),
        ("GET", "/projects/crm/keys".into(), Value::Null),
        ("POST", "/projects/crm/keys".into(), json!({ "name": "x" })),
        ("DELETE", format!("/keys/{id}"), Value::Null),
        ("GET", "/members".into(), Value::Null),
        ("POST", "/members".into(), json!({ "role": "admin" })),
        (
            "POST",
            "/members/invite-admin".into(),
            json!({ "login": "x" }),
        ),
        (
            "PATCH",
            format!("/members/{id}"),
            json!({ "role": "admin" }),
        ),
        ("DELETE", format!("/members/{id}"), Value::Null),
        ("POST", format!("/members/{id}/reset-link"), Value::Null),
        ("GET", "/users".into(), Value::Null),
        ("POST", "/users".into(), user),
        ("PATCH", format!("/users/{id}"), json!({})),
        ("DELETE", format!("/users/{id}"), Value::Null),
        ("GET", "/inbound".into(), Value::Null),
        ("PATCH", "/inbound".into(), json!({ "api_key": true })),
        ("GET", "/projects/crm/verify".into(), Value::Null),
        (
            "POST",
            "/projects/crm/tools/x/sample-assertion".into(),
            Value::Null,
        ),
        ("GET", "/branding".into(), Value::Null),
        ("GET", "/domains".into(), Value::Null),
        ("POST", "/domains".into(), json!({ "domain": "a.example" })),
    ];
    for (m, path, body) in routes {
        let (s, v) = ravi.call(m.parse().unwrap(), &path, body).await;
        assert_eq!(s, 403, "{m} {path}: {v}");
    }
    let (_, servers) = ravi.get("/projects").await;
    assert_eq!(servers.as_array().unwrap().len(), 1);
    assert_eq!(ravi.get("/projects/shop").await.0, 404);
    assert_eq!(ravi.get("/projects/crm").await.0, 200);
}
